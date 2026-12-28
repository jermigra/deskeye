//! Windows per-user configuration and history locations.

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf};

use super::PathProvider;
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath},
};

pub(crate) struct WindowsPathProvider;

impl PathProvider for WindowsPathProvider {
    fn config_path(&self) -> io::Result<PathBuf> {
        Ok(local_app_data()?.join("DeskEye").join("config.toml"))
    }

    fn history_path(&self) -> io::Result<PathBuf> {
        Ok(local_app_data()?.join("DeskEye").join("history.sqlite3"))
    }
}

fn local_app_data() -> io::Result<PathBuf> {
    // SAFETY: the known-folder GUID is static and the returned allocation is
    // released with CoTaskMemFree below.
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG(0), None) }
        .map_err(|error| io::Error::other(format!("could not resolve Local AppData: {error}")))?;
    let raw = path.0;
    if raw.is_null() {
        return Err(io::Error::other(
            "Windows returned an empty Local AppData path",
        ));
    }
    let mut length = 0;
    // SAFETY: SHGetKnownFolderPath returns a null-terminated UTF-16 string.
    unsafe {
        while *raw.add(length) != 0 {
            length += 1;
        }
    }
    // SAFETY: the slice spans the valid string contents, excluding its NUL.
    let path = PathBuf::from(OsString::from_wide(unsafe {
        std::slice::from_raw_parts(raw, length)
    }));
    // SAFETY: `raw` came from SHGetKnownFolderPath and has not been freed.
    unsafe { CoTaskMemFree(Some(raw.cast())) };
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_history_are_separate_from_the_executable_directory() {
        let root = local_app_data().unwrap();
        assert_eq!(
            WindowsPathProvider.config_path().unwrap(),
            root.join("DeskEye").join("config.toml")
        );
        assert_eq!(
            WindowsPathProvider.history_path().unwrap(),
            root.join("DeskEye").join("history.sqlite3")
        );
    }
}
