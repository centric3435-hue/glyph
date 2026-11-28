//! glyph-core: pure editor logic, no GUI. Fully unit-testable.

pub mod buffer;
pub mod cursor;
pub mod diagnostics;
pub mod fs;
pub mod global_index;
pub mod projects;
pub mod search;

pub mod highlight; // M2
pub mod workspace; // M3
