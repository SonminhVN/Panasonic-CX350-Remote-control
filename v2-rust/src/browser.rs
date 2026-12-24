//! The page in a browser: how the app is shown where it has no window of its own, or when that fails.
use crate::app::{App, VERSION};
use crate::util::*;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct Log(pub PathBuf);
impl Log {
    /// Adds a line, starting afresh once the file has grown large.
    pub fn note(&self, text: &str) {
        let small = std::fs::metadata(&self.0).map_or(true, |m| m.len() < 256 << 10);
        let _ = self.0.parent().map(std::fs::create_dir_all);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).write(true).append(small).truncate(!small).open(&self.0) {
            let _ = writeln!(f, "{} {VERSION} {text}", clock());
        }
    }
}

/// The date and time in UTC.
fn clock() -> String {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (z, t) = (s / 86400 + 719468, s % 86400);
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z", yoe + era * 400 + (m <= 2) as i64, t / 3600, t / 60 % 60, t % 60)
}

pub fn browse(url: &str) {
    let _ = if cfg!(windows) { Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn() } else { Command::new("xdg-open").arg(url).spawn() };
}

/// Opens the ordinary browser, then any that is installed, and tells the user what to do if none brings up the page.
pub fn open(app: &Arc<App>, url: &str, log: &Log) {
    app.saw_page.store(false, Ordering::SeqCst);
    let mut ways = vec![(String::new(), "trình duyệt mặc định".to_string())];
    for dir in ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"].iter().filter_map(std::env::var_os) {
        for exe in [r"Microsoft\Edge\Application\msedge.exe", r"Google\Chrome\Application\chrome.exe"] {
            let p = PathBuf::from(&dir).join(exe);
            if p.is_file() {
                ways.push((p.to_string_lossy().into(), exe.into()));
            }
        }
    }
    for (exe, name) in ways {
        if exe.is_empty() {
            browse(url);
        } else {
            let _ = Command::new(exe).arg(url).spawn();
        }
        let end = Instant::now() + ms(12_000);
        while Instant::now() < end {
            if app.saw_page.load(Ordering::SeqCst) || app.quit.wait(ms(100)) {
                return;
            }
        }
        log.note(&format!("Không mở được trang bằng {name}."));
    }
    crate::window::warn(&format!("CX350 RCP đang chạy nhưng máy không mở được cửa sổ hay trình duyệt nào.\n\nHãy mở một trình duyệt bất kỳ và nhập: {url}\n\nChi tiết lỗi: {}", log.0.display()));
}
