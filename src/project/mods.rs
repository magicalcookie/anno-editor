// Owns the other installed mods. It finds them. It mounts the project's
// dependencies under the project, in the mod loader's stacking order. It
// tells which mod a model comes from. It flags models an island takes
// from a mod the project does not depend on.
use crate::editor::Editor;
use anno_core::modinfo::{self, Installed};
use anno_formats::rda;
use gpui_editor_kit::{
    gpui::{prelude::*, *},
    theme,
    widgets::{self, Tone, action, badge, card, card_title, checkbox, empty_state, hint},
};
use std::path::{Path, PathBuf};

/// Names the layer a model an island uses comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Shipped,
    Project,
    /// A dependency's id.
    Mod(String),
    /// Nothing mounted has it.
    Missing,
}

/// Groups the models an island takes from one installed mod. The
/// project does not depend on that mod yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Undeclared {
    pub id: String,
    pub name: String,
    pub models: Vec<String>,
}

impl Editor {
    /// Lists the installed mods, leaving out the project's own copy.
    pub fn scan_mods(&mut self) {
        let Some(install) = &self.install else {
            return;
        };
        let roots = modinfo::roots(self.module, install.dir());
        let own = self.project.mod_id().to_owned();
        self.mods = modinfo::installed(self.module, &roots)
            .into_iter()
            .filter(|m| m.info.id != own)
            .collect();
        // Sort by the shown name, ignoring case. Folder order put "Anno
        // 2070 content for 117" last.
        self.mods.sort_by_cached_key(|m| {
            let name = if m.info.name.is_empty() {
                &m.info.id
            } else {
                &m.info.name
            };
            name.to_lowercase()
        });
    }

    /// Lists the installed mods the project requires. They keep the
    /// project's order.
    pub fn dependencies(&self) -> Vec<&Installed> {
        (self.project.info.requires.iter())
            .filter_map(|id| self.mods.iter().find(|m| m.info.id == *id))
            .collect()
    }

    /// Lists required ids that no installed mod carries.
    pub fn missing_dependencies(&self) -> Vec<String> {
        (self.project.info.requires.iter())
            .filter(|id| !self.mods.iter().any(|m| m.info.id == **id))
            .cloned()
            .collect()
    }

    /// Mounts the dependencies' loose files over the install. It mounts
    /// the project's files last. That matches the game's mod loader.
    /// Islands made here then open like shipped ones. They can use models
    /// from the mods they require.
    pub fn mount_project(&mut self) {
        let Some(install) = &self.install else {
            return;
        };
        let deps: Vec<(String, std::path::PathBuf)> = self
            .dependencies()
            .into_iter()
            .map(|m| (m.info.id.clone(), m.dir.clone()))
            .collect();
        let folder = self.project.folder();
        let mut dirs: Vec<&Path> = deps.iter().map(|(_, d)| d.as_path()).collect();
        dirs.push(&folder);
        if let Err(e) = install.mount_mods(&dirs, self.project.module.project_roots()) {
            eprintln!("Mod folders not mounted: {e:#}");
        }
        self.mounted = deps.into_iter().map(|(id, _)| id).collect();
    }

    pub fn origin(&self, path: &str) -> Origin {
        let Some(install) = &self.install else {
            return Origin::Missing;
        };
        match install.mod_layer(path) {
            Some(layer) => match self.mounted.get(layer) {
                Some(id) => Origin::Mod(id.clone()),
                None => Origin::Project,
            },
            None if install.file(path).is_some() => Origin::Shipped,
            None => Origin::Missing,
        }
    }

    /// Groups the open island's unmounted models by the installed mod
    /// that has them. A model no installed mod has stays out. The island
    /// shows it as missing in any case.
    pub fn undeclared_models(&self) -> Vec<Undeclared> {
        let Some(island) = &self.island else {
            return Vec::new();
        };
        let missing: Vec<String> = island
            .model_paths()
            .into_iter()
            .filter(|p| self.origin(p) == Origin::Missing)
            .collect();
        if missing.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<Undeclared> = Vec::new();
        for m in self
            .mods
            .iter()
            .filter(|m| !self.mounted.contains(&m.info.id))
        {
            let files = data_files(&m.dir);
            let models: Vec<String> = (missing.iter())
                .filter(|p| files.binary_search(p).is_ok())
                .filter(|p| !out.iter().any(|u| u.models.contains(p)))
                .cloned()
                .collect();
            if !models.is_empty() {
                out.push(Undeclared {
                    id: m.info.id.clone(),
                    name: m.info.name.clone(),
                    models,
                });
            }
        }
        out
    }

    /// Makes the project require mod `id`. It writes the manifest and
    /// mounts the mod, so its models can load.
    pub fn add_dependency(&mut self, id: &str) {
        if !self.project.info.requires.iter().any(|r| r == id) {
            self.project.info.requires.push(id.to_owned());
        }
        self.finish_dependency_edit(format!("Now requires {id}"));
    }

    pub fn remove_dependency(&mut self, id: &str) {
        self.project.info.requires.retain(|r| r != id);
        self.finish_dependency_edit(format!("No longer requires {id}"));
    }

    fn finish_dependency_edit(&mut self, done: String) {
        let written = self.project.write();
        self.mount_project();
        self.undeclared = self.undeclared_models();
        match written {
            // Models drawn as missing stay missing in this open island.
            // They load on the next open.
            Ok(_) if self.island.is_some() => self.message(
                format!("{done}. Reopen the island to load the mod’s models"),
                false,
            ),
            Ok(_) => self.message(done, false),
            Err(e) => self.message(
                format!("{done}, but modinfo.json was not written: {e:#}"),
                true,
            ),
        }
    }
}

impl Editor {
    /// Gives the folder Install copies into. See
    /// `modinfo::install_root`.
    pub(crate) fn mods_root(&self) -> Option<PathBuf> {
        let install = self.install.as_ref()?;
        modinfo::install_root(self.module, install.dir())
    }

    /// Opens the mods folder in the file manager. It makes the folder
    /// first. A fresh install has none.
    pub(crate) fn reveal_mods_folder(&self, cx: &mut Context<Self>) {
        if let Some(dir) = self.mods_root() {
            let _ = std::fs::create_dir_all(&dir);
            cx.reveal_path(&dir);
        }
    }

    /// Rescans the mods when the window regains focus. It reports the
    /// scan only when the installed set changed.
    pub(crate) fn rescan_mods_on_return(&mut self, cx: &mut Context<Self>) {
        let ids = |mods: &[Installed]| mods.iter().map(|m| m.info.id.clone()).collect::<Vec<_>>();
        let before = ids(&self.mods);
        self.scan_mods();
        if ids(&self.mods) != before {
            self.mount_project();
            self.message(format!("{} installed mods", self.mods.len()), false);
            cx.notify();
        }
    }

    /// Builds the Rescan button, in secondary style. It runs a real
    /// action. Links only jump to a tab. A return to the editor rescans on
    /// its own. This button covers a mod copied in while the editor kept
    /// focus.
    fn rescan_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        action("Rescan now", Tone::Secondary).on_click(cx.listener(|this, _, _, cx| {
            this.scan_mods();
            this.mount_project();
            this.message(format!("{} installed mods", this.mods.len()), false);
            cx.notify();
        }))
    }

    pub fn render_project_mods(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.install.is_none() {
            return empty_state("Indexing the install…").into_any_element();
        }
        // With nothing installed and nothing to fix, show one card in
        // the Overview column. Tab switches then keep the content in
        // place.
        if self.mods.is_empty()
            && self.undeclared.is_empty()
            && self.missing_dependencies().is_empty()
        {
            // Keep the empty state unframed, a fixed step under the
            // heading. Centred in the page, it floated far from its title.
            // In a top-left card, it left the page blank.
            let body = div().w_full().pt(px(96.)).flex().justify_center().child(
                widgets::empty_state_icon(
                    gpui_editor_kit::icon::Icon::FOLDER,
                    "No other installed mods found",
                )
                .bg(transparent_black())
                // Say how to add a mod here. The list explains ticking
                // once a mod exists to tick. Keep the text to two short
                // lines, as the other empty states do. One 650 px sentence
                // read slowly.
                .child(hint(
                    "Unzip each mod into its own folder in the mods folder:",
                ))
                .child(
                    // Use the body font here. Monospace at this size reads
                    // as letter-spacing: "modinfo . json".
                    hint("For example mods/MyMod/modinfo.json"),
                )
                .child(hint("The list refreshes by itself."))
                .child(
                    div().pt_2().flex().gap_2().child(
                        action("Open mods folder", Tone::Primary)
                            .on_click(cx.listener(|this, _, _, cx| this.reveal_mods_folder(cx))),
                    ), // No Rescan button here. The list refreshes when
                       // the editor regains focus. The line above says so.
                       // The full list keeps its button for a retry.
                )
                // Show the folder's place without opening it. Use the
                // launcher's form: "Steam library › … › mods". Hover gives
                // the full path.
                .when_some(self.mods_root(), |d, dir| {
                    let full = dir.display().to_string();
                    let short = crate::project::short_path(&dir).replace('/', " › ");
                    let shown = if full.contains("/steamapps/common/") {
                        format!("Steam library › {short}")
                    } else {
                        short
                    };
                    d.child(
                        hint(shown)
                            .id("mods-folder-path")
                            .pt_1()
                            .max_w(px(640.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .tooltip(widgets::Tooltip::text("Mods folder", "", full)),
                    )
                }),
            );
            let page = super::overview::page(window).child(
                // Start the heading where the Overview's starts. Tab
                // switches then keep it in place. The card spans the
                // column and centres its contents. The Overview banner
                // does the same.
                super::overview::page_column(window)
                    .child(super::overview::page_header("Dependencies", "Mods this one depends on. The game loads them first; their models appear under Models."))
                    .child(body),
            );
            let handle = self.scrolls.get("project-mods");
            return widgets::vscroll("project-mods", &handle, page)
                .size_full()
                .bg(theme::get().panel)
                .into_any_element();
        }
        // When all mods live in one place, the title says it once. Per-row
        // text such as "game’s mods folder" was noise.
        let one_source = self
            .mods
            .first()
            .map(|m| m.source)
            .filter(|s| self.mods.iter().all(|m| m.source == *s));
        let required = self
            .mods
            .iter()
            .filter(|m| self.project.info.requires.contains(&m.info.id))
            .count();
        // Follow the cards' "Islands · 1" title pattern. Add the ticked
        // count.
        let title = format!(
            "Installed mods · {} · {} required",
            crate::project::count(self.mods.len()),
            crate::project::count(required)
        );
        let mut body = card()
            .child(card_title(
                title,
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        action("Open game mods folder", Tone::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.reveal_mods_folder(cx))),
                    )
                    .child(self.rescan_button(cx)),
            ))
            // Skip this hint with no mods to tick. The empty line below
            // says how to get mods. The page subtitle explains load order.
            // This hint covers only ticking and the ticked count.
            .when(!self.mods.is_empty(), |d| {
                d.child(hint(format!(
                    "{}Tick the ones this mod needs; players must install them too.",
                    one_source.map_or(String::new(), |s| {
                        let place = s.label();
                        // This gives "In the game’s mods folder." or "In
                        // Documents."
                        format!(
                            "In {}{place}. ",
                            if place.starts_with("game") {
                                "the "
                            } else {
                                ""
                            }
                        )
                    })
                )))
            });
        for u in self.undeclared.clone() {
            let id = u.id.clone();
            body = body.child(
                div()
                    .id(SharedString::from(format!("mods-undeclared-{}", u.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme::get().highlight)
                    .child(div().flex_1().text_size(px(11.)).child(format!(
                        "The open island uses {} from {}, which this mod does not require",
                        crate::project::plural(u.models.len(), "model", "models"),
                        u.name
                    )))
                    .child(action("Require it", Tone::Primary).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.add_dependency(&id);
                            cx.notify();
                        },
                    ))),
            );
        }
        for id in self.missing_dependencies() {
            let remove = id.clone();
            body = body.child(
                div()
                    .id(SharedString::from(format!("mods-missing-{id}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(badge("not installed", theme::get().error))
                    .child(div().flex_1().text_size(px(12.)).child(id.clone()))
                    .child(action("Remove", Tone::Secondary).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.remove_dependency(&remove);
                            cx.notify();
                        },
                    ))),
            );
        }
        if self.mods.is_empty() {
            body = body.child(hint(
                "No other installed mods found. Put one in the mods folder; it shows up when you switch back.",
            ));
        }
        for (n, m) in self.mods.iter().enumerate() {
            let required = self.project.info.requires.contains(&m.info.id);
            let id = m.info.id.clone();
            let name = if m.info.name.is_empty() {
                m.info.id.clone()
            } else {
                m.info.name.clone()
            };
            // Keep one line per mod: name first, then id and version
            // muted at the right. Show the id only when it differs from
            // the name. "deep-probe" twice read as a stutter. Show the
            // folder only when mods come from more than one place.
            let mut facts: Vec<String> = Vec::new();
            if m.info.id != name {
                facts.push(m.info.id.clone());
            }
            if one_source.is_none() {
                facts.push(m.source.label().to_owned());
            }
            if !m.info.version.is_empty() {
                facts.push(m.info.version.clone());
            }
            if !m.enabled {
                facts.push("off in the loader".to_owned());
            }
            body = body.child(
                // The whole row toggles. The box and name alone gave too
                // small a target. Cap the row at 760 px. Across the full
                // card, id and version sat 1,300 px from their name. Keep
                // no inset, so the boxes line up with the hint above.
                checkbox(name, required, facts.join(" · "))
                    .id(("installed-mod", n))
                    .max_w(px(760.))
                    .rounded_sm()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.project.info.requires.contains(&id) {
                            this.remove_dependency(&id);
                        } else {
                            this.add_dependency(&id);
                        }
                        cx.notify();
                    })),
            );
        }
        // Use the Overview column and the empty state's page header. The
        // three tabs then line up. The heading stays put with or without
        // mods.
        let page = super::overview::page(window).child(
            super::overview::page_column(window)
                .child(super::overview::page_header(
                    "Dependencies",
                    "Mods this one depends on. The game loads them first; their models appear under Models.",
                ))
                .child(body),
        );
        let handle = self.scrolls.get("project-mods");
        widgets::vscroll("project-mods", &handle, page)
            .size_full()
            .bg(theme::get().panel)
            .into_any_element()
    }
}

/// Lists normalized paths under a mod's `data/`. The list is sorted.
fn data_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.join("data")];
    while let Some(at) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(rel) = path.strip_prefix(dir) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                out.push(rda::normalize_path(&rel).into_owned());
            }
        }
    }
    out.sort_unstable();
    out
}
