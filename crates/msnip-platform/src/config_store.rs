//! Atomic cross-platform `config.json` persistence with lenient per-field loading.

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use msnip_core::AppConfig;

pub fn default_config_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library/Application Support/MSnip/config.json");
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("MSnip").join("config.json");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("msnip").join("config.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("msnip")
            .join("config.json");
    }
    std::env::temp_dir().join("msnip-config.json")
}

pub fn load_config_from(path: &Path) -> AppConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AppConfig::default();
    };
    serde_json::from_str::<AppConfig>(&raw)
        .unwrap_or_default()
        .sanitized()
}

pub fn save_config_to(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir config dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&cfg.clone().sanitized())
        .map_err(|e| format!("serialize config: {e}"))?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, json).map_err(|e| format!("write config tmp: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename config: {e}"))?;
    Ok(())
}

/// Global thread-safe config store backed by `default_config_path()`.
pub struct ConfigStore {
    path: PathBuf,
    inner: RwLock<AppConfig>,
}

impl ConfigStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<ConfigStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self::open(default_config_path()))
    }

    pub fn open(path: PathBuf) -> Self {
        let cfg = load_config_from(&path);
        Self {
            path,
            inner: RwLock::new(cfg),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot(&self) -> AppConfig {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut AppConfig)) -> AppConfig {
        let updated = {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            f(&mut guard);
            *guard = guard.clone().sanitized();
            guard.clone()
        };
        let _ = save_config_to(&self.path, &updated);
        updated
    }

    pub fn reset_defaults(&self) -> AppConfig {
        let def = AppConfig::default();
        {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            *guard = def.clone();
        }
        let _ = save_config_to(&self.path, &def);
        def
    }
}
