//! Small things shared by all: errors, cancelling, sleeping.
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How a command failed.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// The whole camera cannot be reached.
    Gone(String),
    /// 404, which the specification defines as "this camera has no such function".
    Missing(String),
    /// Somebody stopped it.
    Stopped,
    Other(String),
}

pub type Res<T> = Result<T, Fail>;

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fail::Gone(s) | Fail::Missing(s) | Fail::Other(s) => f.write_str(s),
            Fail::Stopped => f.write_str("Đã dừng."),
        }
    }
}

pub fn err<T>(s: impl Into<String>) -> Res<T> {
    Err(Fail::Other(s.into()))
}
pub fn bad() -> Fail {
    Fail::Other("Yêu cầu không hợp lệ.".into())
}

/// A lock that a panic elsewhere does not poison.
pub trait Lock<T> {
    fn get(&self) -> MutexGuard<'_, T>;
}
impl<T> Lock<T> for Mutex<T> {
    fn get(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Tells running work to stop, at once or after a time limit.
pub struct Token {
    off: Mutex<bool>,
    news: Condvar,
    limit: Option<Instant>,
}

impl Token {
    pub fn new() -> Arc<Token> {
        Arc::new(Token { off: Mutex::new(false), news: Condvar::new(), limit: None })
    }
    pub fn lasting(d: Duration) -> Arc<Token> {
        Arc::new(Token { off: Mutex::new(false), news: Condvar::new(), limit: Some(Instant::now() + d) })
    }
    pub fn cancel(&self) {
        *self.off.get() = true;
        self.news.notify_all();
    }
    pub fn off(&self) -> bool {
        *self.off.get()
    }
    /// Sleeps, but wakes up when cancelled; true if it was.
    pub fn wait(&self, d: Duration) -> bool {
        let end = Instant::now() + d;
        let mut g = self.off.get();
        while !*g {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            g = self.news.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
    pub fn check(&self) -> Res<()> {
        if self.off() {
            return Err(Fail::Stopped);
        }
        if self.limit.is_some_and(|l| Instant::now() > l) {
            return err("Ống kính mất quá lâu nên đã dừng.");
        }
        Ok(())
    }
}

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

/// Writes a file so that a crash halfway leaves the old one.
pub fn save(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

/// Loads a JSON file. One that cannot be read is kept aside for the owner to look at.
pub fn load<T: serde::de::DeserializeOwned + Default>(path: &std::path::Path) -> T {
    let Ok(b) = std::fs::read(path) else { return T::default() };
    match serde_json::from_slice(&b) {
        Ok(v) => v,
        Err(_) => {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".loi");
            let _ = std::fs::rename(path, aside);
            T::default()
        }
    }
}
