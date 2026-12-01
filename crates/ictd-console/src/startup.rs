//! CLI argument parsing, config/token loading, and elevation check for `ictd-console`.

use anyhow::Context;
use ictd_common::paths::resolve_config_dir;
use ictd_common::{CommonError, Config};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Parsed command-line options for `ictd-console`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConsoleArgs {
    pub config_dir: Option<PathBuf>,
    pub show_help: bool,
}

/// Resolved localhost API connection details loaded from `config_dir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionConfig {
    pub config_dir: PathBuf,
    pub admin_api_port: u16,
    pub token: String,
}

/// Startup failure modes that determine whether UAC elevation or an error dialog is needed.
#[derive(Debug)]
pub enum LoadConfigError {
    PermissionDenied { path: PathBuf, message: String },
    TokenMissing(PathBuf),
    InvalidToken(PathBuf),
    Other(String),
}

impl std::fmt::Display for LoadConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PermissionDenied { path, message } => {
                write!(f, "Permission denied reading {}: {message}", path.display())
            }
            Self::TokenMissing(path) => write!(
                f,
                "Admin token not found at {}. Start ictd-server first or check --config-dir.",
                path.display()
            ),
            Self::InvalidToken(path) => write!(
                f,
                "Admin token at {} is malformed or too short.",
                path.display()
            ),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

/// Parses CLI arguments (`--config-dir <PATH>`, `--config-dir=<PATH>`, `-h`, `--help`).
pub fn parse_args<I, S>(args: I) -> anyhow::Result<ConsoleArgs>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut out = ConsoleArgs::default();
    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        if arg == "-h" || arg == "--help" {
            out.show_help = true;
        } else if arg == "--config-dir" {
            let val = iter
                .next()
                .context("missing value for --config-dir <PATH>")?;
            if val.trim().is_empty() {
                anyhow::bail!("--config-dir path cannot be empty");
            }
            out.config_dir = Some(PathBuf::from(val));
        } else if let Some(val) = arg.strip_prefix("--config-dir=") {
            if val.trim().is_empty() {
                anyhow::bail!("--config-dir path cannot be empty");
            }
            out.config_dir = Some(PathBuf::from(val));
        } else {
            anyhow::bail!("unknown argument '{arg}' (use --help for usage)");
        }
    }
    Ok(out)
}

/// Resolves the effective config directory from `--config-dir`, `ICTD_CONFIG_DIR`, or default.
#[must_use]
pub fn effective_config_dir(override_dir: Option<&Path>) -> PathBuf {
    resolve_config_dir(override_dir)
}

/// Loads `config.toml` (falling back to port 9180 if absent) and `admin.token` from `config_dir`.
pub fn load_connection_config(config_dir: &Path) -> Result<ConnectionConfig, LoadConfigError> {
    let config_path = config_dir.join("config.toml");
    let admin_api_port = match fs::metadata(&config_path) {
        Ok(_) => match Config::load_or_create(&config_path) {
            Ok(cfg) => cfg.server.admin_api_port,
            Err(CommonError::Io { path, source })
                if source.kind() == ErrorKind::PermissionDenied =>
            {
                return Err(LoadConfigError::PermissionDenied {
                    path,
                    message: source.to_string(),
                });
            }
            Err(e) => return Err(LoadConfigError::Other(e.to_string())),
        },
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            return Err(LoadConfigError::PermissionDenied {
                path: config_path,
                message: e.to_string(),
            });
        }
        Err(_) => Config::default().server.admin_api_port,
    };

    let token_path = config_dir.join("admin.token");
    let raw_token = fs::read_to_string(&token_path).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => LoadConfigError::PermissionDenied {
            path: token_path.clone(),
            message: e.to_string(),
        },
        ErrorKind::NotFound => LoadConfigError::TokenMissing(token_path.clone()),
        _ => LoadConfigError::Other(format!("Failed to read {}: {e}", token_path.display())),
    })?;

    let token = raw_token.trim().to_string();
    if token.len() < 32 {
        return Err(LoadConfigError::InvalidToken(token_path));
    }

    Ok(ConnectionConfig {
        config_dir: config_dir.to_path_buf(),
        admin_api_port,
        token,
    })
}

/// Returns usage text for `--help`.
#[must_use]
pub fn usage_text() -> &'static str {
    "ICTDiskless Admin Console\n\nUSAGE:\n    ictd-console.exe [--config-dir <PATH>]\n\nOPTIONS:\n    --config-dir <PATH>    Server configuration directory (default: ICTD_CONFIG_DIR or C:\\ProgramData\\ICTDiskless)\n    -h, --help             Print help information\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_common::config::load_or_create_admin_token;
    use tempfile::tempdir;

    #[test]
    fn parses_cli_args_variants() {
        let a = parse_args(["--config-dir", r"D:\cfg"]).unwrap();
        assert_eq!(a.config_dir, Some(PathBuf::from(r"D:\cfg")));
        assert!(!a.show_help);

        let b = parse_args([r"--config-dir=C:\test\cfg"]).unwrap();
        assert_eq!(b.config_dir, Some(PathBuf::from(r"C:\test\cfg")));

        let c = parse_args(["--help"]).unwrap();
        assert!(c.show_help);

        assert!(parse_args(["--config-dir"]).is_err());
        assert!(parse_args(["--unknown"]).is_err());
    }

    #[test]
    fn loads_port_and_token_from_config_dir() {
        let tmp = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.server.admin_api_port = 9280;
        cfg.save_atomic(&tmp.path().join("config.toml")).unwrap();
        let token = load_or_create_admin_token(&tmp.path().join("admin.token")).unwrap();

        let loaded = load_connection_config(tmp.path()).unwrap();
        assert_eq!(loaded.admin_api_port, 9280);
        assert_eq!(loaded.token, token);
        assert_eq!(loaded.config_dir, tmp.path());
    }

    #[test]
    fn defaults_port_to_9180_when_config_toml_missing() {
        let tmp = tempdir().unwrap();
        let token = load_or_create_admin_token(&tmp.path().join("admin.token")).unwrap();

        let loaded = load_connection_config(tmp.path()).unwrap();
        assert_eq!(loaded.admin_api_port, 9180);
        assert_eq!(loaded.token, token);
    }

    #[test]
    fn detects_missing_or_short_token() {
        let tmp = tempdir().unwrap();
        assert!(matches!(
            load_connection_config(tmp.path()),
            Err(LoadConfigError::TokenMissing(_))
        ));

        fs::write(tmp.path().join("admin.token"), "short\n").unwrap();
        assert!(matches!(
            load_connection_config(tmp.path()),
            Err(LoadConfigError::InvalidToken(_))
        ));
    }

    #[test]
    fn effective_config_dir_prefers_override() {
        let custom = PathBuf::from(r"C:\Temp\ictd-test");
        assert_eq!(effective_config_dir(Some(&custom)), custom);
    }
}
