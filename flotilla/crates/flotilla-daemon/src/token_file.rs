//! A daemon-owned file holding one bearer token, named in `daemon.toml`. It is read for each
//! request, so replacing it needs no restart, and what it holds is named in no error or `Debug`.
use std::path::{Path, PathBuf};

use reqwest::header::HeaderValue;

pub(crate) struct TokenFile {
    path: PathBuf,
}

impl TokenFile {
    /// The file `configured` names: `~/.config/flotilla/...` is under the daemon's config
    /// directory, `~/...` under the home directory, and a relative path under the config directory.
    pub(crate) fn new(config_dir: &Path, configured: &Path) -> Self {
        Self { path: resolve(config_dir, configured) }
    }

    /// The `Authorization` header the file's token makes now, marked sensitive so that a
    /// request's `Debug` hides it.
    pub(crate) async fn authorization(&self) -> Result<HeaderValue, String> {
        let path = self.path.display();
        let token = tokio::fs::read_to_string(&self.path).await.map_err(|error| format!("read token file {path}: {error}"))?;
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {}", token.trim())).map_err(|_| format!("token file {path} holds no header value"))?;
        authorization.set_sensitive(true);
        Ok(authorization)
    }
}

fn resolve(config_dir: &Path, configured: &Path) -> PathBuf {
    let text = configured.to_string_lossy();
    if let Some(rest) = text.strip_prefix("~/.config/flotilla/") {
        return config_dir.join(rest);
    }
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    if configured.is_absolute() {
        configured.to_path_buf()
    } else {
        config_dir.join(configured)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_paths_resolve_under_the_config_directory() {
        let config = Path::new("/etc/flotilla");
        assert_eq!(resolve(config, Path::new("~/.config/flotilla/ntfy-token")), config.join("ntfy-token"));
        assert_eq!(resolve(config, Path::new("ntfy-token")), config.join("ntfy-token"));
        assert_eq!(resolve(config, Path::new("/run/ntfy-token")), PathBuf::from("/run/ntfy-token"));
    }
}
