//! XDG base-directory locations, used on Linux and macOS alike so terminal
//! users find DeskEye's files in the same place on both.

use std::{env, ffi::OsStr, io, path::PathBuf};

use super::PathProvider;

pub(crate) struct XdgPathProvider;

impl PathProvider for XdgPathProvider {
    fn config_path(&self) -> io::Result<PathBuf> {
        resolve(
            env::var_os("XDG_CONFIG_HOME").as_deref(),
            env::var_os("HOME").as_deref(),
            ".config",
            "config.toml",
            "XDG_CONFIG_HOME",
        )
    }

    fn history_path(&self) -> io::Result<PathBuf> {
        resolve(
            env::var_os("XDG_DATA_HOME").as_deref(),
            env::var_os("HOME").as_deref(),
            ".local/share",
            "history.sqlite3",
            "XDG_DATA_HOME",
        )
    }
}

fn resolve(
    xdg_home: Option<&OsStr>,
    home: Option<&OsStr>,
    fallback: &str,
    filename: &str,
    variable: &str,
) -> io::Result<PathBuf> {
    let root = match xdg_home.filter(|value| !value.is_empty()) {
        Some(root) => PathBuf::from(root),
        None => PathBuf::from(home.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("set {variable} or HOME"))
        })?)
        .join(fallback),
    };
    Ok(root.join("deskeye").join(filename))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_takes_precedence_and_does_not_require_home() {
        for home in [Some(OsStr::new("/home/test")), None] {
            assert_eq!(
                resolve(
                    Some(OsStr::new("/xdg")),
                    home,
                    ".config",
                    "config.toml",
                    "XDG_CONFIG_HOME"
                )
                .unwrap(),
                PathBuf::from("/xdg/deskeye/config.toml")
            );
        }
    }

    #[test]
    fn absent_or_empty_xdg_uses_home_for_both_locations() {
        for xdg in [None, Some(OsStr::new(""))] {
            for (fallback, filename) in [
                (".config", "config.toml"),
                (".local/share", "history.sqlite3"),
            ] {
                assert_eq!(
                    resolve(
                        xdg,
                        Some(OsStr::new("/home/test")),
                        fallback,
                        filename,
                        "XDG"
                    )
                    .unwrap(),
                    PathBuf::from("/home/test")
                        .join(fallback)
                        .join("deskeye")
                        .join(filename)
                );
            }
        }
    }

    #[test]
    fn missing_environment_reports_the_relevant_variable() {
        for variable in ["XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
            let error = resolve(None, None, ".config", "config.toml", variable).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
            assert!(error.to_string().contains(variable));
        }
    }
}
