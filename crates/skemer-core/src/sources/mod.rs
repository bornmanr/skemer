pub mod flatpak;
pub mod npm;

pub use flatpak::{
    flatpak_available, parse_installed, parse_updates, FlatpakCli, FlatpakScope, FlatpakSource,
};
pub use npm::{npm_available, parse_outdated, NpmCli, NpmSource};
