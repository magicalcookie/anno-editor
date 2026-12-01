// What the editor shares across Anno games: the `Module` a game crate
// provides (`game`), how a preset lights an island (`ambient`, `cube`,
// `water`), island and map data (`island`, `map`, `fertility`, `harbour`),
// the shared model (`neutral`), file kinds (`files`), wording (`text`),
// install and mod lookup (`discovery`, `modinfo`, `project`), and UI screen
// data (`ui`). Each game's own values and code live in its crate under games/.

pub mod ambient;
pub mod cube;
pub mod discovery;
pub mod fertility;
pub mod files;
pub mod game;
pub mod harbour;
pub mod island;
pub mod map;
pub mod modinfo;
pub mod neutral;
pub mod project;
pub mod text;
pub mod ui;
pub mod water;
