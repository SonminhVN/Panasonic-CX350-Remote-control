//! The settings file, shared with the earlier version of the app.
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_CAMS: usize = 12;

/// One camera. An empty user name means the shared account.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CamConfig {
    pub name: String,
    pub host: String,
    pub http_port: i32,
    pub ndi: bool, // the camera is in NDI|HX mode, where IP REMOTE and so P2 are off
    pub p2: bool,
    pub p2_port: i32,
    pub username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_password: bool,
}

/// The TriCaster whose pictures the scopes may show.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TriConfig {
    pub host: String,
    pub username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_password: bool,
    #[serde(skip)]
    pub port: u16, // 80 unless a test says otherwise
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub tricaster: TriConfig,
    pub username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_password: bool,
    pub lan: bool,
    #[serde(deserialize_with = "list")]
    pub cams: Vec<CamConfig>,
}

fn list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<CamConfig>, D::Error> {
    Ok(Option::<Vec<CamConfig>>::deserialize(d)?.unwrap_or_default()) // the earlier version wrote null for none
}

fn host_ok(h: &str) -> bool {
    let b = h.as_bytes();
    !b.is_empty() && b.len() <= 253 && b.iter().all(|c| c.is_ascii_alphanumeric() || b".-".contains(c)) && b[0].is_ascii_alphanumeric() && b[b.len() - 1].is_ascii_alphanumeric()
}
fn user_bad(u: &str) -> bool {
    u.chars().any(|c| c == '"' || c == '\\' || c < ' ')
}

impl Config {
    /// Checks a configuration from the form and fills blank passwords from the previous one.
    pub fn accept(&mut self, old: &Config) -> Res<()> {
        if self.cams.is_empty() || self.cams.len() > MAX_CAMS {
            return err(format!("Số camera phải từ 1 đến {MAX_CAMS}."));
        }
        if self.password.is_empty() && self.username == old.username {
            self.password = old.password.clone();
        }
        self.has_password = false;
        let t = &mut self.tricaster;
        (t.host, t.has_password) = (t.host.trim().into(), false);
        if !t.host.is_empty() && !host_ok(&t.host) {
            return err("Địa chỉ IP của TriCaster không hợp lệ. Ví dụ: 192.168.0.50");
        }
        if user_bad(&t.username) {
            return err("Tên đăng nhập TriCaster có ký tự không hợp lệ.");
        }
        if t.password.is_empty() && t.host == old.tricaster.host && t.username == old.tricaster.username {
            t.password = old.tricaster.password.clone();
        }
        let mut seen: Vec<(String, i32)> = vec![];
        for (i, c) in self.cams.iter_mut().enumerate() {
            (c.host, c.name, c.has_password) = (c.host.trim().into(), c.name.trim().into(), false);
            if c.name.is_empty() {
                c.name = format!("CAM {}", i + 1);
            }
            if c.name.chars().count() > 24 {
                return err(format!("Tên camera {} dài quá 24 ký tự.", i + 1));
            }
            if !host_ok(&c.host) {
                return err(format!("Địa chỉ IP của camera {} không hợp lệ. Ví dụ: 192.168.0.10", i + 1));
            }
            if !(1..=65535).contains(&c.http_port) || !(1..=65535).contains(&c.p2_port) {
                return err(format!("Cổng của camera {} phải từ 1 đến 65535.", i + 1));
            }
            let key = (c.host.to_lowercase(), c.http_port);
            if let Some(j) = seen.iter().position(|k| *k == key) {
                return err(format!("Camera {} và camera {} trùng địa chỉ.", j + 1, i + 1));
            }
            seen.push(key);
            if user_bad(&c.username) || user_bad(&self.username) {
                return err("Tên đăng nhập có ký tự không hợp lệ.");
            }
            if c.password.is_empty()
                && !c.username.is_empty()
                && let Some(o) = old.cams.iter().find(|o| o.host == c.host && o.username == c.username)
            {
                c.password = o.password.clone();
            }
        }
        Ok(())
    }

    /// The configuration without passwords.
    pub fn public(&self) -> Config {
        let mut c = self.clone();
        let hide = |p: &mut String, has: &mut bool| {
            *has = !p.is_empty();
            p.clear();
        };
        hide(&mut c.password, &mut c.has_password);
        hide(&mut c.tricaster.password, &mut c.tricaster.has_password);
        for k in &mut c.cams {
            hide(&mut k.password, &mut k.has_password);
        }
        c
    }
}

pub fn config_path() -> PathBuf {
    let dir = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    dir.unwrap_or_default().join("CX350-RCP").join("config.json")
}
