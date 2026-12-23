// Facade module — see CLAUDE.md "Module Facade Pattern".
#[allow(clippy::module_inception)]
pub mod config;
pub mod init;
pub mod keymap;
pub mod persistence;
pub mod readers;
pub mod sections;
pub mod state;
pub mod theme;
pub mod theme_choice;
pub mod theme_file;
pub mod themes;
pub mod warnings;

// `CustomExportEntry` is reported "unused" because the inner `pub mod config` shadows the parent
// name in dead-code analysis, but removing it breaks resolution in `src/export/`.
#[allow(unused_imports)]
pub use config::{
    AppearanceMode, AppearanceSetting, Config, ConfigWarning, CustomExportEntry, FiguresEnabled,
    ImagesEnabled, LoadedConfig, RemoteImagePolicy, WarningKind,
};
pub use keymap::{Action, CoalesceKind, KeyBindingOverrides, KeyMap, KeyMapError};
pub use persistence::{
    config_reads_allowed, config_writes_allowed, disable_config_dir, unpersisted_suffix,
    NOT_PERSISTED_NOTE,
};
pub use readers::list_export_stylesheets;
pub use state::{cursor_key, State};
pub use theme::Theme;
pub use theme_choice::ThemeChoice;
pub use theme_file::ThemeFile;
