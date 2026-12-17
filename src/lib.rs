//! FontDropper: drop font archives, folders or font files to install them for the
//! current user on Windows or macOS, then tidy away the originals.

pub mod cleanup;
pub mod engine;
pub mod extract;
pub mod fontmeta;
pub mod icon;
pub mod installer;
pub mod settings;
pub mod util;
