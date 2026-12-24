//! There is no window of its own outside Windows; the page in a browser takes its place.
use crate::browser::Log;
use crate::native::Native;
use std::sync::Arc;

pub fn run(_: Native, _: usize, _: Arc<Log>, _: Box<dyn Fn() + Send>, _: Box<dyn FnOnce(Box<dyn Fn() + Send>)>) -> Result<(), String> {
    Err("chưa có cửa sổ riêng cho hệ điều hành này".into())
}
pub fn allow_foreground() {}
pub fn warn(text: &str) {
    eprintln!("{text}");
}
