// Owns the Project workspace's Overview pane and the project lifecycle.
// It shows mod details from modinfo.json. It shows install state, the
// project's islands and its other files. It switches between projects. It
// runs the New project dialog.
use super::Project;
use crate::editor::{Editor, Leave, Workspace};
use crate::games::GameExt;
use crate::island::{file_name, island_path};
use anno_core::modinfo::{self, id_from_name, valid_id};
use gpui_editor_kit::{
    field::{EditEvent, Filter, TextEdit, text_field},
    gpui::{prelude::*, *},
    theme,
    widgets::{
        self, Tone, Tooltip, action, badge, card, card_title, confirm_button, field_note,
        field_row, hint, segmented,
    },
};
use std::path::{Path, PathBuf};

/// Caps the other staged files listed by name. A count covers the rest.
const LISTED_FILES: usize = 12;

/// Names the mod detail, island name or search the user is typing into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Id,
    Version,
    Creator,
    Description,
    Category,
    /// The reserved range's first GUID.
    GuidBase,
    /// The new name for the project island at this index.
    Island(usize),
    /// The Models page search. It filters as the user types. It saves
    /// nothing.
    ModelSearch,
}

/// Names the New project dialog field that takes keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewField {
    Name,
    Id,
}

pub struct NewProject {
    name: TextEdit<()>,
    id: TextEdit<()>,
    /// True once the user types in the id field. Until then, the id
    /// follows the name.
    id_typed: bool,
    typing: NewField,
    /// Parent folder for the new mod. The mod folder takes the id as its
    /// name.
    parent: PathBuf,
}

impl NewProject {
    /// Gives the active field's buffer to the platform text input.
    pub(crate) fn typing(&mut self) -> &mut dyn gpui_editor_kit::field::InputBuffer {
        match self.typing {
            NewField::Name => &mut self.name,
            NewField::Id => &mut self.id,
        }
    }
}

/// Holds the Project workspace's UI state on the editor.
#[derive(Default)]
pub struct ProjectUi {
    pub editing: Option<TextEdit<Field>>,
    pub new_project: Option<NewProject>,
    /// Models pane selection. `model` is the selected cfg.
    /// `model_filter` below is the source group on show.
    pub model: Option<String>,
    pub model_filter: super::models::Filter,
    /// Project islands that place each model, once the scan lands.
    pub usage: Option<std::sync::Arc<std::collections::BTreeMap<String, Vec<String>>>>,
    pub usage_loading: bool,
    /// State of the game's copy at the last check. Checks run at save,
    /// install and project switch. See `refresh_installed`. Render reads
    /// this field, not the disk.
    pub installed: Installed,
    /// The Models page search text, once applied. During typing, the
    /// edit's own text filters the list.
    pub model_query: String,
    /// True when the Models page lists only this mod's unplaced models.
    pub models_unused_only: bool,
    /// Files an update would change, while the game's copy is older. The
    /// outdated state can then name what the game lacks.
    pub install_changes: Vec<(String, super::Change)>,
}

/// Names the state of the game's copy against the project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Installed {
    #[default]
    No,
    Current,
    /// The project saved after this copy was installed.
    Older,
    /// The folder at the target belongs to another mod.
    Other,
}

/// Builds a card title with its count, once the count is above zero.
/// Three bold "· 0" titles on a new project's front page read like a
/// database view.
fn counted(title: &str, n: usize) -> String {
    if n == 0 {
        title.to_owned()
    } else {
        format!("{title} · {}", super::count(n))
    }
}

/// Help text for the mod id. The details card and the New project dialog
/// share these words. Each place adds its own extra note.
const MOD_ID_HELP: &str = "Folder name, and the id other mods depend on.";

impl Editor {
    /// Switches to the project in `folder`. Callers reach this through
    /// `leave`, so unsaved edits get their prompt first.
    pub fn open_project(&mut self, folder: &Path) {
        match Project::open(folder, self.module) {
            Ok(project) => {
                self.island = None;
                self.map = None;
                // Drop the shipped-map dialog here. Its question and its
                // pending switch belonged to the old project.
                self.map_dialog = None;
                self.ui = None;
                self.pending_save = false;
                self.project = project;
                self.project_ui = ProjectUi::default();
                self.undeclared.clear();
                super::remember(&self.config, folder);
                self.scan_mods();
                self.mount_project();
                self.refresh_installed();
                let missing = self.missing_dependencies();
                if missing.is_empty() {
                    self.message(
                        format!("Opened {} ({})", self.project.info.name, folder.display()),
                        false,
                    );
                } else {
                    self.message(
                        format!(
                            "Opened {}. Required mods not installed: {}",
                            self.project.info.name,
                            missing.join(", ")
                        ),
                        true,
                    );
                }
                self.switch(Workspace::Project);
            }
            Err(e) => self.message(format!("Not opened: {e:#}"), true),
        }
    }

    /// File → Open mod folder…
    pub fn pick_project_folder(&mut self, cx: &mut Context<Self>) {
        self.pick_path("Open a mod folder", true, cx, |this, path, cx| {
            this.leave(Leave::Project(path), cx)
        });
    }

    /// Opens a file or folder picker. The choice goes to `then`.
    pub fn pick_path(
        &mut self,
        prompt: &'static str,
        directories: bool,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| {
                then(this, path, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// File → New project…
    pub fn open_new_project(&mut self, _: &mut Context<Self>) {
        // The dialog will take the keys. Apply a half-typed value first.
        // A value its field refuses keeps the keys in that field.
        if let Err(e) = self.end_typing() {
            return self.message(e, true);
        }
        self.project_ui.new_project = Some(NewProject {
            name: TextEdit::new((), "", Filter::Text),
            id: TextEdit::new((), "", Filter::Text),
            id_typed: false,
            typing: NewField::Name,
            parent: self.config.join("mods"),
        });
    }

    fn create_project(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &self.project_ui.new_project else {
            return;
        };
        if d.name.text.trim().is_empty() {
            return self.message("Give the project a name first", true);
        }
        let (name, id) = (d.name.text.trim().to_owned(), d.id.text.trim().to_owned());
        let folder = d.parent.join(&id);
        match Project::create(&folder, &name, &id, self.module) {
            Ok(_) => {
                self.project_ui.new_project = None;
                self.leave(Leave::Project(folder), cx);
            }
            Err(e) => self.message(format!("Not created: {e:#}"), true),
        }
    }

    /// Handles keys for the New project dialog and the Overview fields.
    /// Enter applies. Escape backs out. Tab moves between dialog fields.
    pub fn project_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if let Some(d) = &mut self.project_ui.new_project {
            match key {
                "escape" => self.project_ui.new_project = None,
                "enter" => self.create_project(cx),
                "tab" => {
                    d.typing = match d.typing {
                        NewField::Name => NewField::Id,
                        NewField::Id => NewField::Name,
                    }
                }
                _ => {
                    let edit = match d.typing {
                        NewField::Name => &mut d.name,
                        NewField::Id => &mut d.id,
                    };
                    if edit.key_down_in(event, cx) == EditEvent::Ignored {
                        return;
                    }
                    if d.typing == NewField::Id {
                        d.id_typed = true;
                    } else if !d.id_typed {
                        d.id = TextEdit::new((), id_from_name(&d.name.text), Filter::Text);
                    }
                }
            }
            cx.notify();
            return;
        }
        let Some(edit) = &mut self.project_ui.editing else {
            return;
        };
        match edit.key_down_in(event, cx) {
            EditEvent::Commit => {
                let edit = self.project_ui.editing.take().expect("an edit");
                self.apply_field(edit.field, edit.text.trim());
            }
            EditEvent::Cancel => self.project_ui.editing = None,
            EditEvent::Changed | EditEvent::Ignored => {}
        }
        cx.notify();
    }

    fn apply_field(&mut self, field: Field, text: &str) {
        let info = &mut self.project.info;
        match field {
            Field::Name if text.is_empty() => {
                return self.message("The project needs a name", true);
            }
            Field::Name => info.name = text.to_owned(),
            Field::Version => {
                let parts: Vec<&str> = text.split('.').collect();
                if parts.len() != 3 || parts.iter().any(|p| p.parse::<u32>().is_err()) {
                    return self.message("The version is three numbers: MAJOR.minor.patch", true);
                }
                info.version = text.to_owned();
            }
            Field::Creator => info.creator = text.to_owned(),
            Field::Description => info.description = text.to_owned(),
            Field::Category => info.category = text.to_owned(),
            Field::GuidBase => match super::parse_guid_base(text) {
                Some(base) => self.project.set_guid_base(base),
                None => {
                    return self.message(
                            "The range start is the first GUID of your reserved range, a number like 1,938,924,000",
                            true,
                        );
                }
            },
            Field::Id => return self.change_mod_id(text),
            Field::Island(index) => return self.rename_island(index, text),
            Field::ModelSearch => {
                self.project_ui.model_query = text.to_owned();
                return;
            }
        }
        self.finish_project_edit("Saved the mod details".into());
    }

    fn change_mod_id(&mut self, id: &str) {
        let old = self.project.mod_id().to_owned();
        if id == old {
            return;
        }
        if !valid_id(id) {
            return self.message(
                "A mod id is letters, digits, '-', '_' and '.', not starting with '.' or '-'",
                true,
            );
        }
        match self.project.set_mod_id(id) {
            Ok(folder) => {
                super::remember(&self.config, &folder);
                self.mount_project();
                // An installed copy under the old id would load as a
                // second mod. It would carry the same islands. Leave its
                // removal to the user.
                let stale = (self.install.as_ref())
                    .zip(self.module.packaging())
                    .is_some_and(|(i, packaging)| {
                        [
                            modinfo::install_root(self.module, i.dir()),
                            Some(i.dir().join(packaging.mods_folder)),
                        ]
                        .iter()
                        .flatten()
                        .any(|root| root.join(&old).exists())
                    });
                self.message(
                    if stale {
                        format!(
                            "The mod id is now {id}. The game still has mods/{old}; uninstall it from the game before installing again, or both load"
                        )
                    } else {
                        format!("The mod id is now {id}")
                    },
                    stale,
                );
            }
            Err(e) => self.message(format!("Mod id not changed: {e:#}"), true),
        }
    }

    fn rename_island(&mut self, index: usize, name: &str) {
        let Some(entry) = self.project.islands.get(index).cloned() else {
            return;
        };
        if file_name(name).trim_matches('_').is_empty() {
            return self.message("The island needs a name", true);
        }
        let open = self.island.as_ref().is_some_and(|i| i.path == entry.path);
        if open && self.island.as_ref().is_some_and(|i| i.dirty()) {
            return self.message("Save the island (Ctrl S) before renaming it", true);
        }
        let Some(islands) = self.module.islands() else {
            return;
        };
        let to = island_path(islands, &entry.region.to_ascii_lowercase(), name);
        if self.install.as_ref().is_some_and(|i| i.file(&to).is_some()) {
            return self.message(format!("{to} is a shipped file; pick another name"), true);
        }
        if let Err(e) = self.project.rename_island(&entry.path, &to) {
            return self.message(format!("Not renamed: {e:#}"), true);
        }
        if open && let Some(i) = &mut self.island {
            i.path = to.clone();
        }
        self.rebuild_test_maps();
        self.finish_project_edit(format!("Renamed to {to}"));
    }

    fn delete_island(&mut self, index: usize) {
        let Some(entry) = self.project.islands.get(index).cloned() else {
            return;
        };
        if self.island.as_ref().is_some_and(|i| i.path == entry.path) {
            self.island = None;
        }
        let files = self.project.remove_island(&entry.path);
        self.rebuild_test_maps();
        self.finish_project_edit(format!("Deleted {} and its {files} file(s)", entry.path));
    }

    /// Replans the test maps. They name island paths, so they need a new
    /// plan after islands move or go.
    fn rebuild_test_maps(&mut self) {
        if self.project.maps.is_empty() {
            return;
        }
        let plans = match &self.install {
            Some(install) if self.project.islands.iter().any(|i| i.listing.on_test_map) => {
                crate::playtest::plan(install, self.assets.as_deref(), &self.project).ok()
            }
            _ => None,
        };
        match plans {
            Some(plans) => crate::playtest::apply(plans, &mut self.project),
            None => self.project.set_maps(Vec::new()),
        }
    }

    /// Writes the project after an edit. It reports the change to the
    /// user.
    pub fn finish_project_edit(&mut self, done: String) {
        let written = self.project.write();
        self.mount_project();
        self.project_ui.usage = None;
        match written {
            Ok(_)
                if {
                    self.refresh_installed();
                    self.project_ui.installed == Installed::Older
                } =>
            {
                self.message(
                    format!("{done}. The game has the old version until you install again"),
                    false,
                )
            }
            Ok(_) => self.message(done, false),
            Err(e) => self.message(
                format!("{done}, but the project was not written: {e:#}"),
                true,
            ),
        }
    }

    fn uninstall_mod(&mut self) {
        let Some(install) = &self.install else {
            return self.message("No install is open", true);
        };
        match self.project.uninstall(install.dir(), self.project.mod_id()) {
            Ok(true) => {
                self.refresh_installed();
                self.message(
                    format!("Removed mods/{} from the game", self.project.mod_id()),
                    false,
                )
            }
            Ok(false) => self.message("The mod is not installed", false),
            Err(e) => self.message(format!("Not uninstalled: {e:#}"), true),
        }
    }

    /// Checks the game's copy again. See `ProjectUi::installed`.
    pub fn refresh_installed(&mut self) {
        self.project_ui.installed = self.check_installed();
        // Run the file comparison at save, install and project switch.
        // Mods carry tens of files. The work stays well under one frame.
        self.project_ui.install_changes = match (self.installed_copy(), self.project_ui.installed) {
            (Some(copy), Installed::Older) => {
                super::changes_since(&self.project.folder(), &copy, 50)
            }
            _ => Vec::new(),
        };
    }

    /// Lists what an update brings, one line per file. The banner and the
    /// Update button's tooltip use the lines. One reads "Updates
    /// islands/cove.a7m".
    pub fn install_change_lines(&self, max: usize) -> Vec<String> {
        let changes = &self.project_ui.install_changes;
        let mut lines: Vec<String> = changes
            .iter()
            .take(max)
            .map(|(path, change)| {
                // Use verbs for what the update will do to the game's
                // copy. "Removed" read as already gone.
                let verb = match change {
                    super::Change::Added => "Adds",
                    super::Change::Changed => "Updates",
                    super::Change::Removed => "Removes",
                };
                format!("{verb} {path}")
            })
            .collect();
        if changes.len() > max {
            lines.push(format!("and {} more", changes.len() - max));
        }
        lines
    }

    /// Sums the update in one line. It reads like "1 to update · 49 to
    /// remove from the game's copy". The file list behind it folds away.
    /// Five raw paths once pushed the page down by 140 px.
    pub fn install_change_summary(&self) -> Option<String> {
        let changes = &self.project_ui.install_changes;
        if changes.is_empty() {
            return None;
        }
        let n = |c| changes.iter().filter(|(_, k)| *k == c).count();
        let mut parts = Vec::new();
        for (count, word) in [
            (n(super::Change::Changed), "to update"),
            (n(super::Change::Added), "to add"),
            (n(super::Change::Removed), "to remove from the game’s copy"),
        ] {
            if count > 0 {
                parts.push(format!("{count} {word}"));
            }
        }
        Some(parts.join(" · "))
    }

    /// Gives the install action's label. The label follows the state of
    /// the game's copy.
    pub fn install_label(&self) -> &'static str {
        match self.project_ui.installed {
            Installed::Older => "Update game copy",
            Installed::Current => "Installed ✓",
            _ => "Install",
        }
    }

    /// Finds the game's copy of this mod. It can sit in the install root.
    /// It can sit in `<install>/mods`, where installs once went. The next
    /// install moves an old copy to the new root.
    fn installed_copy(&self) -> Option<PathBuf> {
        let packaging = self.module.packaging()?;
        let install = self.install.as_ref()?;
        [
            modinfo::install_root(self.module, install.dir())?,
            install.dir().join(packaging.mods_folder),
        ]
        .into_iter()
        .map(|root| root.join(self.project.mod_id()))
        .find(|copy| copy.join("modinfo.json").exists())
    }

    fn check_installed(&self) -> Installed {
        let Some(copy) = self.installed_copy() else {
            return Installed::No;
        };
        if !self.project.owns_install(&copy) {
            return Installed::Other;
        }
        // A copy carries its copy time. Each save rewrites the manifest.
        // A project manifest newer than the copy's means a save since the
        // install.
        let time = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        match (
            time(self.project.folder().join("modinfo.json")),
            time(copy.join("modinfo.json")),
        ) {
            (Some(saved), Some(copied)) if saved > copied => Installed::Older,
            _ => Installed::Current,
        }
    }

    /// Builds a one-line text field for `field`. It shows `value`. A click
    /// starts the edit.
    pub(super) fn detail_field(
        &self,
        field: Field,
        value: &str,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let editing = (self.project_ui.editing.as_ref())
            .filter(|e| e.field == field)
            .map(|e| e.display());
        let start = value.to_owned();
        let id = SharedString::from(format!("project-field-{field:?}"));
        // The description is prose. Give it three wrapping lines at full
        // width. Short values need no 700 px bar.
        let input = if field == Field::Description {
            gpui_editor_kit::field::text_area(id, value, editing, placeholder, 3)
        } else {
            // Use two widths only. Short values (a version, a category, a
            // GUID) take their natural width. The rest take the column
            // width. The card then keeps one right edge. Four widths left
            // it ragged.
            let short = match field {
                Field::Version | Field::GuidBase | Field::Category => Some(180.),
                // Match the Library search width here.
                Field::ModelSearch => Some(260.),
                _ => None,
            };
            match short {
                Some(w) => text_field(id, value, editing, placeholder)
                    .w(px(w))
                    .max_w_full(),
                None => text_field(id, value, editing, placeholder).w_full(),
            }
        };
        input.on_click(cx.listener(move |this, _, window, cx| {
            this.focus.focus(window, cx);
            // A move to another field applies this field's text, as Enter
            // does. Invalid text still reports its reason. A plain draft
            // swap lost normal form input. A click in the open field leaves
            // its draft alone.
            match this.project_ui.editing.take() {
                Some(open) if open.field == field => {
                    this.project_ui.editing = Some(open);
                    return;
                }
                Some(open) => this.apply_field(open.field, open.text.trim()),
                None => {}
            }
            this.project_ui.editing = Some(TextEdit::new(field, start.clone(), Filter::Text));
            cx.notify();
        }))
    }

    pub fn render_project_overview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Request each island's map picture for its row. The Islands pane
        // does the same.
        self.start_thumbs();
        if let Some(thumbs) = &mut self.thumbs {
            thumbs.request(self.project.islands.iter().map(|i| i.path.as_str()));
        }
        self.poll_thumbs(cx);
        let info = self.project.info.clone();
        let installed = self.project_ui.installed;

        let header = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(info.name.clone()),
                    )
                    // Tag the game this project belongs to. Use a tinted
                    // tag. An outline read as a focused field. A grey fill
                    // read as disabled.
                    .child(
                        div()
                            .px_2()
                            .py(px(1.))
                            .rounded(px(3.))
                            // Keep the filled tag muted. In link blue it
                            // read as a link. With a border it read as a
                            // button.
                            .bg(theme::get().secondary)
                            .text_size(px(11.))
                            .text_color(theme::get().muted)
                            .child(self.game.profile().title),
                    )
                    .child(div().flex_1()),
            )
            // Put the reveal link after the path it opens. A lone header
            // button sat far from the path. It also fought the banner's
            // action for weight.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(hint(format!(
                        "v{} · {} ·",
                        info.version,
                        super::short_path(&self.project.folder())
                    )))
                    .child(
                        div()
                            .id("overview-reveal")
                            .text_size(px(11.))
                            .text_color(theme::get().accent)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child("Show in file manager")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.reveal_path(&this.project.folder().join("modinfo.json"))
                            })),
                    ),
            );

        // State the game's copy here. The top bar chip holds the action
        // button.
        let (text, color) = match installed {
            Installed::No => (
                "Not in the game yet. Install copies the mod into the mods folder.",
                theme::get().border,
            ),
            // Use this short headline only while a test can run. Test in
            // game installs the mod itself, so "update before testing"
            // read as two steps. The headline takes the top bar's words.
            // The summary below says what an update does. Test in game's
            // tooltip says that it updates too.
            Installed::Older if self.playtest_blocker().is_none() => {
                ("Game copy is out of date", theme::get().highlight)
            }
            Installed::Older => (
                "An older copy of this mod is installed in the game. Update it to see your changes there.",
                theme::get().highlight,
            ),
            Installed::Current => (
                "The game has the current version; it loads on the next start.",
                theme::get().ok,
            ),
            Installed::Other => (
                "Another mod in the game uses this mod id. Change the id below before installing.",
                theme::get().error,
            ),
        };
        // Use one row here: state first, action second. Keep the card
        // neutral, with the state colour as a leading stripe. A full amber
        // card outweighed the rest of the page.
        let status = card()
            .relative()
            .overflow_hidden()
            .border_color(theme::get().border)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(3.))
                    .bg(color),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    // Keep any test note on its own line under the state.
                    // Beside the Update button, it read as that button's
                    // caption.
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            // Give the state heading weight while work
                            // waits. At body weight, the page's main status
                            // read as a caption.
                            .child(
                                div()
                                    .text_size(px(if installed == Installed::Older {
                                        13.
                                    } else {
                                        12.
                                    }))
                                    .when(installed == Installed::Older, |d| {
                                        d.font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .child(text),
                            )
                            // Name what the game lacks here. "Older" alone
                            // does not say what an update brings. The
                            // test-map note lives in the Islands card,
                            // beside its islands.
                            .when_some(
                                (installed == Installed::Older)
                                    .then(|| self.install_change_summary())
                                    .flatten(),
                                |d, summary| {
                                    let (fold, open) = widgets::disclosure_link(
                                        "overview-install-files",
                                        "Show files",
                                        "Hide files",
                                        window,
                                        cx,
                                    );
                                    d.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(theme::get().muted)
                                                    .child(summary),
                                            )
                                            .child(fold.text_size(px(11.))),
                                    )
                                    .when(open, |d| {
                                        d.children(self.install_change_lines(50).into_iter().map(
                                            |line| {
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(theme::get().muted)
                                                    .font_family(theme::MONO_FONT)
                                                    .child(line)
                                            },
                                        ))
                                    })
                                },
                            ),
                    )
                    // Keep Test disabled, with its reason, until an island
                    // can test. With nothing to test, put the reason in
                    // words at the button's place. A tooltip alone hid it.
                    .child(match self.playtest_blocker() {
                        // The Islands card states this case. No button
                        // belongs here.
                        Some(_) if self.project.islands.iter().all(|i| !i.listing.on_test_map) => {
                            div().into_any_element()
                        }
                        // A game with no packaging cannot run Test in
                        // game. Make test map is the step it offers. Test
                        // stays off, with its reason.
                        Some(why) if self.module.packaging().is_none() => div()
                            .flex()
                            .gap_2()
                            .child(widgets::action_off("Test in game…", why))
                            .child(match self.test_map_blocker() {
                                Some(why) => {
                                    widgets::action_off("Make test map", why).into_any_element()
                                }
                                None => action("Make test map", Tone::Secondary)
                                    .tooltip(Tooltip::text(
                                        "Make test map",
                                        "",
                                        "Writes the game's test map for these islands into the project folder",
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.make_test_map();
                                        cx.notify();
                                    }))
                                    .into_any_element(),
                            })
                            .into_any_element(),
                        Some(why) => widgets::action_off("Test in game…", why).into_any_element(),
                        // Name the update in the label while the copy is
                        // old. Only the tooltip said it before.
                        None => action(
                            if installed == Installed::Older {
                                "Update & test in game…"
                            } else {
                                "Test in game…"
                            },
                            Tone::Secondary,
                        )
                        .tooltip(Tooltip::text(
                            "Test in game",
                            "",
                            "Updates the game copy, then starts the game on the test map",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_playtest();
                            cx.notify();
                        }))
                        .into_any_element(),
                    })
                    // Put the fix beside the warning. It runs the same
                    // action as the top bar chip.
                    .when(
                        self.module.packaging().is_some()
                            && matches!(installed, Installed::No | Installed::Older),
                        |d| {
                            d.child(
                                action(
                                    if installed == Installed::No {
                                        "Install"
                                    } else {
                                        "Update game copy"
                                    },
                                    // With no island yet, New island is the
                                    // lead action. An update has little new
                                    // to show then.
                                    if self.project.islands.is_empty() {
                                        Tone::Secondary
                                    } else {
                                        Tone::Primary
                                    },
                                )
                                // In secondary form it keeps the banner's
                                // amber edge. It is still the action the
                                // banner asks for.
                                .when(self.project.islands.is_empty(), |b| {
                                    b.border_color(theme::get().highlight)
                                        .text_color(theme::get().highlight)
                                })
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.install_mod(cx);
                                        cx.notify();
                                    },
                                )),
                            )
                        },
                    ),
            );

        let mut details = card()
            .child(card_title("Mod details", div()))
            .child(field_row(
                "Name",
                self.detail_field(Field::Name, &info.name, "Shown in the mod list", cx),
            ))
            .child(field_row(
                "Mod id",
                self.detail_field(Field::Id, &info.id, "name-creator", cx),
            ))
            // Keep one help line under the field. Hover gives the reason
            // the id must stay fixed.
            .child(
                field_note(format!("{MOD_ID_HELP} Keep it once published."))
                    .id("mod-id-help")
                    .tooltip(widgets::Tooltip::text(
                        "Mod id",
                        "",
                        "Mods that depend on this one find it by its id: changing it after publishing breaks them",
                    )),
            )
            .child(field_row(
                "Version",
                self.detail_field(Field::Version, &info.version, "1.0.0", cx),
            ))
            .child(field_row(
                "Author",
                self.detail_field(Field::Creator, &info.creator, "Your name", cx),
            ))
            .child(field_row(
                "Description",
                self.detail_field(
                    Field::Description,
                    &info.description,
                    "What the mod adds",
                    cx,
                ),
            ))
            .child(field_row(
                "Category",
                self.detail_field(Field::Category, &info.category, "Misc", cx),
            ));
        let difficulties = modinfo::difficulties(self.module);
        if let Some(&default) = difficulties.first() {
            details = details
                .child(field_row(
                    "Difficulty",
                    segmented(
                        "project-difficulty",
                        difficulties.iter().map(|&d| {
                            let mut label = d.to_owned();
                            label[..1].make_ascii_uppercase();
                            (d.to_owned(), label.into())
                        }),
                        &if info.difficulty.is_empty() {
                            default.to_owned()
                        } else {
                            info.difficulty.clone()
                        },
                        cx,
                        |this, d, _, _| {
                            this.project.info.difficulty = d;
                            this.finish_project_edit("Saved the mod details".into());
                        },
                    ),
                ))
                // Spell the field's job out. A bare value such as
                // "unchanged" read as a pending edit or an island setting.
                .child(field_note(
                    "Tells players how the mod affects difficulty; mod managers show it.",
                ));
        }
        // Fold registry setup under its own heading. Open among the daily
        // fields, it read as one more form to fill in now. Its heading
        // states the reservation state, so the warning stays in view. A
        // game with no packaging adds no assets. It has no range to show.
        if let (Some(base), Some(packaging)) = (self.project.guid_base(), self.module.packaging()) {
            let (publishing, publishing_open) =
                widgets::collapsible("overview-publishing", "Publishing", false, window, cx);
            let reserved = self.project.guid_reserved();
            details = details.child(
                publishing.child(
                    div()
                        .ml_2()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme::get().muted)
                        // Use grey here, not amber. The state is fine
                        // until publishing. Amber marks blocks to play.
                        // Draw a ring for an open step. A filled dot read
                        // as a one-item list bullet.
                        .when(!reserved, |d| {
                            d.child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(theme::get().muted),
                            )
                        })
                        .child(if reserved {
                            format!("GUIDs {} – {}", base, base + packaging.guid_range.size - 1)
                        } else {
                            "GUIDs not reserved".to_owned()
                        }),
                ),
            );
            if publishing_open {
                details = details.child(field_row(
                "First GUID",
                // Show the value in its row, as other fields do. The
                // registry link stays a small action beside it.
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1()
                    .child(
                        // Run the row to the field column's right edge.
                        // Other rows end there too.
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            // Keep the field editable. The reserved range
                            // goes in here. Publishing then stays in the
                            // editor.
                            .child(
                                self.detail_field(
                                    Field::GuidBase,
                                    // Show raw digits. Users paste a GUID
                                    // into XML. Thousands commas would ride
                                    // along.
                                    &base.to_string(),
                                    "first GUID",
                                    cx,
                                )
                                .flex_1()
                                .min_w_0(),
                            )
                            .child(
                                action("Reserve GUIDs ↗", Tone::Secondary)
                                    .h(px(24.))
                                    .text_size(px(11.))
                                    .on_click(move |_, _, cx| cx.open_url(packaging.guid_range.registry)),
                            ),
                    )
                    // State the value's source below it. A reservation
                    // and an id-picked base both look like a settled
                    // number.
                    .child(if self.project.guid_reserved() {
                        hint(format!(
                            "Islands this mod creates are numbered {} – {}; ones already in it keep theirs.",
                            base,
                            base + packaging.guid_range.size - 1
                        ))
                    } else {
                        // Use a small muted ring here, with muted words.
                        // The state matters at publishing time. Full amber
                        // text fought the update banner, as if both were
                        // faults. Take full width too. A start-aligned
                        // column sized the row to its unwrapped text, past
                        // the card edge.
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap(px(6.))
                            .child(
                                div()
                                    .mt(px(6.))
                                    .size(px(7.))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    // Reuse the heading's ring shape. One
                                    // mark serves one state.
                                    .border_1()
                                    .border_color(theme::get().muted),
                            )
                            // `flex_1` with `min_w_0` lets the hint wrap
                            // inside the card. A bare hint ran past its
                            // edge.
                            .child(hint(
                                // Keep the wizard's sentence word for
                                // word. One state gets one line.
                                "GUIDs aren’t reserved yet. Fine for testing; reserve before publishing.",
                            ).flex_1().min_w_0())
                    }),
            ));
            }
        }

        let missing = self.missing_dependencies();
        let mut requires = card()
            // Count this card in its title. Put its tab jump on the
            // heading row. Other cards put their way in there too.
            .child(card_title(
                counted("Dependencies", info.requires.len()),
                div()
                    .id("overview-dependencies")
                    .text_size(px(12.))
                    .text_color(theme::get().accent)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child("Manage dependencies →")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_pane(crate::editor::Pane::ProjectMods);
                        cx.notify();
                    })),
            ))
            .child(hint(if info.requires.is_empty() {
                "Needs no other mods.".to_owned()
            } else {
                format!("Needs {}.", info.requires.join(", "))
            }));
        if !missing.is_empty() {
            requires = requires.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::get().error)
                    .child(format!("Not installed here: {}", missing.join(", "))),
            );
        }
        for u in self.undeclared.clone() {
            let id = u.id.clone();
            requires = requires.child(
                div()
                    .id(SharedString::from(format!("undeclared-{}", u.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(theme::get().highlight)
                            .child(format!(
                                "The open island uses {} from {}, which this mod does not require.",
                                plural(u.models.len(), "model", "models"),
                                u.name
                            )),
                    )
                    .child(action("Require it", Tone::Primary).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.add_dependency(&id);
                            cx.notify();
                        },
                    ))),
            );
        }

        let islands = self.overview_islands(window, cx);
        let layouts = self.overview_layouts(cx);
        let others = self.overview_files(window, cx);
        // Give both danger rows one shape. Text sits on the left. The
        // button sits on the right.
        let danger_row = |title: &'static str, what: &'static str, button: Stateful<Div>| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(12.)).child(title))
                        .child(hint(what)),
                )
                .child(div().w(px(220.)).flex().justify_end().child(button))
        };
        // Keep the danger zone folded at first. Maintenance must not
        // outweigh content work.
        let (heading, danger_open) =
            widgets::collapsible("project-danger", "Danger zone", false, window, cx);
        // Use a card like the others in the column, folded or open. A bare
        // disclosure row under three framed cards read as stray. The red
        // frame arrives with the open buttons.
        let mut danger = card()
            .when(danger_open, |c| c.border_color(theme::get().danger_border))
            .child(heading.my_0().border_t_0().text_size(px(13.)));
        if danger_open {
            danger = danger.child(danger_row(
                "Clear the project",
                "Removes every island and edited file from the mod. The mod details stay; the game folder is not touched.",
                confirm_button(
                    "clear-project",
                    "Clear project…",
                    "Drop every island and file?",
                    window,
                    cx,
                    |this, _, _| {
                        this.island = None;
                        this.project.clear();
                        this.finish_project_edit("Cleared the project".into());
                    },
                ),
            ));
        }
        if danger_open && matches!(installed, Installed::Current | Installed::Older) {
            danger = danger.child(danger_row(
                "Uninstall from the game",
                "Deletes the mod’s folder in the game; the project stays.",
                confirm_button(
                    "uninstall",
                    "Uninstall…",
                    "Remove the game’s copy?",
                    window,
                    cx,
                    |this, _, _| this.uninstall_mod(),
                ),
            ));
        }

        // Wide windows get two columns. Content sits on the left.
        // Publishing sits on the right. Narrow windows stack the columns.
        let wide = window.viewport_size().width > px(1300.);
        let column = || div().flex_1().min_w_0().flex().flex_col().gap_4();
        // In wide form, the left column holds the mod's content. The right
        // holds its details. Cards keep their own height. Maintenance sits
        // at the foot of the left column. Narrow form uses one column, with
        // maintenance last.
        let content = if wide {
            div().flex().flex_col().gap_4().child(
                // End both columns on one line once the mod has islands.
                // The Islands card stretches to Mod details' foot, since
                // its list grows. Other cards fit their content. With no
                // islands, the card fits its own height. A stretch then
                // left its buttons and link over a blank band.
                div()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(
                        // Stretch the column only when its rows fill the
                        // space. With one island, a stretch left an empty
                        // band below.
                        column()
                            .when(self.project.islands.len() >= 3, |c| c.self_stretch())
                            .child(if self.project.islands.len() < 3 {
                                islands
                            } else {
                                islands.flex_1()
                            })
                            .children(layouts)
                            .child(others)
                            .child(requires)
                            // Keep maintenance under the left column. A
                            // page-wide slot below both columns sat in the
                            // pocket the shorter column left. The columns
                            // then ended apart.
                            .child(danger),
                    )
                    .child(column().child(details)),
            )
        } else {
            column()
                .child(islands)
                .children(layouts)
                .child(others)
                .child(details)
                .child(requires)
                .child(danger)
        };
        let body = page(window).child(
            page_column(window)
                .child(header)
                .child(status)
                .child(content),
        );
        let handle = self.scrolls.get("project-overview");
        widgets::vscroll("project-overview", &handle, body)
            .size_full()
            .bg(theme::get().panel)
            .into_any_element()
    }

    fn overview_islands(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut list = card().child(card_title(
            counted("Islands", self.project.islands.len()),
            div()
                .flex()
                .gap_2()
                // Make New island primary while the project has no
                // island. It is the first job then. With islands present,
                // it steps back. The update banner leads instead.
                .child(
                    action(
                        "New island…",
                        if self.project.islands.is_empty()
                            || !matches!(
                                self.project_ui.installed,
                                Installed::Older | Installed::No
                            )
                        {
                            Tone::Primary
                        } else {
                            Tone::Secondary
                        },
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_wizard(cx);
                        cx.notify();
                    })),
                )
                // Put Import after New island. File → Islands and the
                // Island viewport use that order.
                .child(
                    action("Import island…", Tone::Secondary)
                        .tooltip(widgets::Tooltip::text(
                            "Import island",
                            "",
                            (self.import_sources().iter())
                                .map(|m| m.profile().title)
                                .collect::<Vec<_>>()
                                .join(" or "),
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_import(cx);
                            cx.notify();
                        })),
                ),
        ));
        if self.project.islands.is_empty() {
            list = list
                .child(hint(
                    "No islands yet. Start a new one, or bring one over from the other game.",
                ))
                // A third start exists: edit a shipped island. It lives in
                // another workspace. This link says so.
                .child(
                    div()
                        .id("overview-browse-islands")
                        .pt_1()
                        .text_size(px(12.))
                        .text_color(theme::get().accent)
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child("Or edit one of the game’s islands →")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.island_kind = crate::island::IslandKind::Playable;
                            this.switch(crate::editor::Workspace::Island);
                            this.show_pane(crate::editor::Pane::IslandList);
                            cx.notify();
                        })),
                );
        } else if self.project.islands.iter().all(|i| !i.listing.on_test_map) {
            // Show this note only when an island exists to tick. With
            // none, File → Test in game already gives the reason.
            list = list.child(hint(
                "None is on the test map; tick \"On the test map\" in an island’s settings to use Test in game.",
            ));
        }
        for (index, i) in self.project.islands.iter().enumerate() {
            let name = super::island_name(&i.path).to_owned();
            let role = (self.module.islands())
                .and_then(|r| r.rules().role(&i.listing.kind))
                .map_or(i.listing.kind.as_str(), |r| r.label);
            let path = i.path.clone();
            let open = self.island.as_ref().is_some_and(|o| o.path == i.path);
            // Draw the row as the Islands pane draws one. It shows the
            // island's map, its name, and a fact line under the name. A
            // name click opens the island. Rename turns the name into its
            // field. A field that stayed open made the card read as a form.
            let renaming = self
                .project_ui
                .editing
                .as_ref()
                .is_some_and(|e| e.field == Field::Island(index));
            let picture = self.thumbs.as_ref().and_then(|t| t.get(&i.path));
            let title: AnyElement = if renaming {
                self.detail_field(Field::Island(index), &name, "Island name", cx)
                    .tooltip(Tooltip::text("Rename", "Enter", "Type a new name"))
                    .into_any_element()
            } else {
                let path = path.clone();
                div()
                    .id(("project-island-name", index))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    // Use link blue for the name. It opens the island.
                    // Islands pane rows do the same.
                    .text_color(theme::get().accent)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_island(&path, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            };
            let rename_from = name.clone();
            list = list.child(
                div()
                    .id(("project-island", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        // Use 64 px for the map picture. At 40 px the
                        // island read as a dark smudge.
                        div()
                            .size(px(64.))
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .overflow_hidden()
                            .bg(rgb(crate::colors::SEA))
                            .children(picture.map(|p| img(p).size_full())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(title)
                            // End the fact line with a bare "island". A
                            // longer tail such as "Regular or start"
                            // trailed off.
                            .child(hint(format!(
                                "{} · {} · {role} island",
                                self.island_rules().province_short(&i.region),
                                i.class()
                            )))
                            // State the test-map flag in this list. Before
                            // this row, only the open island's Inspector
                            // showed it.
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .text_size(px(11.))
                                    .text_color(theme::get().muted)
                                    .child(
                                        div()
                                            .text_color(if i.listing.on_test_map {
                                                theme::get().success
                                            } else {
                                                theme::get().muted
                                            })
                                            .child(if i.listing.on_test_map {
                                                "✓"
                                            } else {
                                                "○"
                                            }),
                                    )
                                    .child(if i.listing.on_test_map {
                                        "On the test map"
                                    } else {
                                        "Not on the test map"
                                    }),
                            ),
                    )
                    .when(open, |d| d.child(badge("open", theme::get().accent)))
                    // Put Open first among the row buttons. With the name
                    // link as the only way in, the row showed Rename and
                    // Delete alone. The daily action then looked least
                    // clickable. Keep Open neutral. The banner holds the
                    // screen's primary action.
                    .when(!renaming, |d| {
                        let path = path.clone();
                        d.child(action("Open", Tone::Secondary).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.open_island(&path, cx);
                                cx.notify();
                            },
                        )))
                    })
                    .when(!renaming, |d| {
                        d.child(
                            // Use a framed button for Rename, beside
                            // Delete. As blue link text, it read as a second
                            // link to the island.
                            action("Rename", Tone::Secondary).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.focus.focus(window, cx);
                                    this.project_ui.editing = Some(TextEdit::new(
                                        Field::Island(index),
                                        rename_from.clone(),
                                        Filter::Text,
                                    ));
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(confirm_button(
                        format!("delete-island-{index}"),
                        "Delete",
                        "Really delete?",
                        window,
                        cx,
                        move |this, _, _| this.delete_island(index),
                    )),
            );
        }
        list
    }

    /// Renders the project's map layouts. Each one opens in the Map
    /// workspace. New and Open match the Map view's actions. It returns
    /// None for a game whose maps do not open in the editor.
    fn overview_layouts(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.maps()?;
        let rules = self.island_rules();
        let open = self
            .map
            .as_ref()
            .filter(|m| !m.shipped)
            .and_then(|m| m.path.as_deref());
        let mut list = card().child(card_title(
            counted("Map layouts", self.project.layouts.len()),
            div()
                .flex()
                .gap_2()
                .child(
                    action("New map layout…", Tone::Secondary).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.open_new_map(cx);
                            cx.notify();
                        },
                    )),
                )
                .child(action("Open map…", Tone::Secondary).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.open_map_dialog(cx);
                        cx.notify();
                    },
                ))),
        ));
        if self.project.layouts.is_empty() {
            list = list.child(hint(
                "No layouts yet. Start one on a shipped sea, or open one of the game's maps and save it as a layout.",
            ));
        }
        for (index, l) in self.project.layouts.iter().enumerate() {
            let path = l.path.clone();
            let detail = crate::map::panels::layout_detail(rules, l);
            let here = open == Some(l.path.as_str());
            list = list.child(
                div()
                    .id(("project-layout", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child({
                                let path = path.clone();
                                div()
                                    .id(("project-layout-name", index))
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::get().accent)
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .child(l.name.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_map(&path, cx);
                                        cx.notify();
                                    }))
                            })
                            .child(hint(detail)),
                    )
                    .when(here, |d| d.child(badge("open", theme::get().accent)))
                    .child(action("Open", Tone::Secondary).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.open_map(&path, cx);
                            cx.notify();
                        },
                    ))),
            );
        }
        Some(list)
    }

    /// Lists edited files that are neither islands nor models. The
    /// Overview shows them as "Other edited files". The status bar counts
    /// the same set.
    pub fn other_edited_files(&self) -> Vec<String> {
        let models: Vec<String> = super::models::project_cfg_files(&self.project);
        // A layout owns its variants' map files. It also owns side files
        // with the same stem, `.a7tinfo` and `.a7te`. The Map layouts card
        // lists those files, so they stay out here.
        let stem = |p: &str| p.rsplit_once('.').map_or(p, |(s, _)| s).to_owned();
        let layouts: Vec<String> = (self.project.layouts.iter())
            .flat_map(|l| l.variants.iter().map(|v| stem(&v.path)))
            .collect();
        (self.project.other_files().into_iter())
            .filter(|f| !models.contains(f) && !layouts.contains(&stem(f)))
            .collect()
    }

    /// Sums what the mod holds, in Overview terms. One result reads "1
    /// island · 25 models · 3 other files". A raw written-file count once
    /// read "1410 edited game files". It counted each model's meshes and
    /// textures. The Overview at the same time said no other files were
    /// edited.
    pub fn mod_contents(&self) -> String {
        // Count models, not model files. Each model brings meshes and
        // textures with it.
        let models = self.project.models().len();
        let others = self.other_edited_files().len();
        let mut parts = vec![super::plural(
            self.project.islands.len(),
            "island in the mod",
            "islands in the mod",
        )];
        if models > 0 {
            parts.push(super::plural(models, "model", "models"));
        }
        if !self.project.layouts.is_empty() {
            parts.push(super::plural(
                self.project.layouts.len(),
                "map layout",
                "map layouts",
            ));
        }
        if others > 0 {
            parts.push(super::plural(others, "other file", "other files"));
        }
        parts.join(" · ")
    }

    fn overview_files(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let others = self.other_edited_files();
        // Both entry points live in other workspaces. These links name
        // them. In the empty state, the links sit on the heading row. The
        // Islands card puts its buttons there too. On a line of their own
        // under one sentence, the card read as scaffolding.
        let link = |id: &'static str, label: &'static str, to: crate::editor::Workspace| {
            div()
                .id(id)
                .text_size(px(12.))
                .text_color(theme::get().accent)
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch(to);
                    cx.notify();
                }))
        };
        let ways = div().flex().gap_4().when(others.is_empty(), |d| {
            d.child(link(
                "overview-edit-ui",
                "Edit a UI screen →",
                crate::editor::Workspace::Ui,
            ))
            .when(self.supports(crate::editor::Workspace::Model), |d| {
                d.child(link(
                    "overview-edit-model",
                    "Edit a model →",
                    crate::editor::Workspace::Model,
                ))
            })
            .child(link(
                "overview-browse-assets",
                "Browse game files →",
                crate::editor::Workspace::Assets,
            ))
        });
        let mut list = card().child(card_title(
            counted("Other edited files", others.len()),
            ways,
        ));
        if others.is_empty() {
            list = list.child(hint(
                "None yet. UI edits and replaced game files show up here.",
            ));
        }
        for (n, f) in others.iter().take(LISTED_FILES).enumerate() {
            let path = f.clone();
            list = list.child(
                div()
                    .id(("other-file", n))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .child(f.clone()),
                    )
                    .child(confirm_button(
                        format!("remove-file-{n}"),
                        "Remove",
                        "Really remove?",
                        window,
                        cx,
                        move |this, _, _| {
                            this.project.remove_file(&path);
                            this.finish_project_edit(format!("Removed {path}"));
                        },
                    )),
            );
        }
        if others.len() > LISTED_FILES {
            list = list.child(hint(format!("… and {} more", others.len() - LISTED_FILES)));
        }
        list
    }

    pub fn render_new_project(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let d = self.project_ui.new_project.as_ref()?;
        let id_ok = valid_id(d.id.text.trim());
        let ready = id_ok && !d.name.text.trim().is_empty();
        // Name the wrong field in the wait reason. With a name set and a
        // bad id, the old text still said "Enter a name".
        let waits = if d.name.text.trim().is_empty() {
            "Enter a name to create the project"
        } else {
            "Fix the Mod id to create the project"
        };
        let shown =
            |edit: &TextEdit<()>, field: NewField| (d.typing == field).then(|| edit.display());
        let field = |id: &'static str, edit: &TextEdit<()>, which: NewField, placeholder| {
            text_field(id, &edit.text, shown(edit, which), placeholder).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(d) = &mut this.project_ui.new_project {
                        d.typing = which;
                    }
                    cx.notify();
                },
            ))
        };
        // Name the target game in the title. A project belongs to one
        // game.
        let card = widgets::dialog(format!("New {} project", self.game.profile().title.split(':').next().unwrap_or("")))
            .w(px(560.))
            .gap_2()
            .child(hint(
                "A project is one mod: its islands, models and edited files, saved as a mod-loader mod folder.",
            ))
            // Put labels above fields, as the New island dialog does. Leave
            // one step below the description. The first field then clears
            // that text.
            .child(hint("Name · required").mt_2())
            .child(field("new-project-name", &d.name, NewField::Name, "e.g. Northern Isles"))

            // The id follows the name until the user types in it. The help
            // line below says so. In the label, that note read as a
            // developer note.
            .child(hint("Mod id"))
            .child(field("new-project-id", &d.id, NewField::Id, "e.g. northern-isles"))
            .child(hint(if id_ok || d.id.text.is_empty() {
                // Explain the two names here. The game and other mods see
                // the id. State the valid characters only when a character
                // is wrong. That text sits below.
                format!(
                    "{}{MOD_ID_HELP}",
                    if d.id_typed { "" } else { "Made from the name until you change it. " }
                )
            } else {
                "Not a usable id: letters, digits, '-', '_' and '.', not starting with '.' or '-'".into()
            }))
            .child(hint("Project folder"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        // Size the path to its own text. Change… then
                        // follows the path it changes. It does not wait at
                        // the dialog edge.
                        div()
                            .min_w_0()
                            .text_size(px(11.))
                            .flex()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            // Show the final path as the user types. Light
                            // the id part. A dim token stands in until an
                            // id exists.
                            .child(format!(
                                "{}{}",
                                super::short_path(&d.parent),
                                std::path::MAIN_SEPARATOR
                            ))
                            .child(match d.id.text.trim() {
                                // With no id yet, show a token in the slot.
                                // A dim example read as a real target.
                                // "<mod-id>" read as raw markup. Bracketed
                                // words read as a folder with that name.
                                // Keep the token unframed. A framed token
                                // read as a field to click.
                                "" => div().text_color(theme::get().disabled).child("‹mod id›"),
                                id => div().text_color(theme::get().accent).child(id.to_string()),
                            }),
                    )
                    // Use a link after the path, not a full button. A
                    // button weighed as much as Create and Cancel. Most
                    // users leave this setting alone.
                    .child(
                        div()
                            .id("new-project-parent")
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(theme::get().accent)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child("Change…")
                            .tooltip(widgets::Tooltip::text(
                                "Choose parent folder",
                                "",
                                "The folder the new mod folder goes in",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                            this.pick_path(
                                "Folder to put the new mod folder in",
                                true,
                                cx,
                                |this, path, _| {
                                    if let Some(d) = &mut this.project_ui.new_project {
                                        d.parent = path;
                                    }
                                },
                                                        );
                        })),
                    ),
            )
            .child(
                // Put the buttons on a band of their own, under a rule.
                // The New island dialog does the same.
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .mt_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme::get().border)
                    .items_center()
                    // State the wait reason beside Create. A dimmed main
                    // button with no reason on show read as broken.
                    .when(!ready, |d| {
                        d.child(div().flex_1().child(hint(waits)))
                    })
                    .child(action("Cancel", Tone::Secondary).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.project_ui.new_project = None;
                            cx.notify();
                        },
                    )))
                    .child(if ready {
                        action("Create project", Tone::Primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.create_project(cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        // Keep Create off until the form can create. Use
                        // the kit's disabled look. A dimmed primary still
                        // read as clickable.
                        widgets::primary_off("Create project", waits)
                            .into_any_element()
                    }),
            );
        Some(widgets::modal("new-project", card))
    }
}

/// Builds the centred column for a Project tab. Tab switches keep one
/// content width. Callers use `page(window).child(page_column(window)…)`.
/// `page_column` below sets the width.
pub(super) fn page(_window: &Window) -> Div {
    div().w_full().flex().justify_center()
}

pub(super) fn page_column(window: &Window) -> Div {
    let wide = window.viewport_size().width > px(1300.);
    div()
        .w_full()
        .max_w(px(if wide { 1280. } else { 780. }))
        .px_6()
        .py_5()
        .flex()
        .flex_col()
        .gap_4()
}

/// Builds a Project tab's heading. It sits where the Overview shows the
/// project name. It gives the tab's name and one muted line on its
/// contents. Without a heading, an empty tab showed a lone card a third
/// down the page. That card read as a dialog.
pub(super) fn page_header(title: impl Into<SharedString>, about: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(hint(about))
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
