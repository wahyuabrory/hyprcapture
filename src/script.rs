use crate::config::*;
pub fn after(_: &Option<std::path::PathBuf>, _: Mode, _: &Meta) {}
pub fn load() -> anyhow::Result<()> { Ok(()) }
pub fn ensure() -> std::path::PathBuf { dir().join("init.rn") }
