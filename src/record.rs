use crate::{capture::WindowInfo, config::*, img::Rect};
pub enum Target { Area(Rect), Window(WindowInfo) }
pub struct Job { pub target: Target, pub cfg: Config, pub meta: Meta, pub mode: Mode }
pub fn problem(_: &Config, _: bool) -> Option<String> { None }
pub fn has_alpha(_: Format) -> bool { false }
pub fn start(_: Job) {}
pub fn stop() {}
pub fn stop_and_wait() {}
pub fn active() -> bool { false }
pub fn state() -> String { String::new() }
