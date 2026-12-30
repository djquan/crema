//! The native folder dialog. Cancelling leaves the current library alone.

use std::path::PathBuf;

use iced::{Task, window};

type Choice = Result<Option<PathBuf>, String>;

#[cfg(any(not(unix), target_os = "macos"))]
pub(super) fn pick_folder(_: Option<window::Id>, title: &'static str) -> Task<Choice> {
    Task::future(async move {
        Ok(rfd::AsyncFileDialog::new()
            .set_title(title)
            .pick_folder()
            .await
            .map(|folder| folder.path().to_path_buf()))
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn pick_folder(window: Option<window::Id>, title: &'static str) -> Task<Choice> {
    let parent = match window {
        Some(id) => window::run(id, unix::parent),
        None => Task::done(None),
    };
    parent.then(move |parent| Task::future(choose(title, parent)))
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn choose(title: &'static str, parent: Option<ashpd::WindowIdentifier>) -> Choice {
    use ashpd::desktop::file_chooser::SelectedFiles;
    use ashpd::{Error, PortalError};

    let selection = SelectedFiles::open_file()
        .identifier(parent)
        .title(title)
        .directory(true)
        .multiple(false)
        .send()
        .await
        .and_then(|request| request.response());
    match selection {
        Ok(files) => match files.uris() {
            [uri] => unix::local_folder(uri.as_str())
                .map(Some)
                .ok_or_else(|| "Choose a folder on this computer.".into()),
            _ => Err("The folder window did not return a single folder.".into()),
        },
        // The GTK portal reports Escape as Other and the Cancel button as Cancelled.
        Err(
            Error::Response(_)
            | Error::Portal(PortalError::Cancelled(_) | PortalError::WindowDestroyed(_)),
        ) => Ok(None),
        Err(Error::PortalNotFound(_) | Error::Zbus(_) | Error::IO(_)) => {
            super::background("opening the folder window", move || unix::zenity(title)).await?
        }
        Err(error) => Err(format!("Could not choose a folder: {error}")),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod unix {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::process::Command;

    pub(super) fn parent(window: &dyn iced::Window) -> Option<ashpd::WindowIdentifier> {
        use iced::window::raw_window_handle::RawWindowHandle;

        let xid = match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => handle.window,
            RawWindowHandle::Xcb(handle) => handle.window.get().into(),
            _ => return None,
        };
        Some(ashpd::WindowIdentifier::from_xid(xid))
    }

    // A file URI can contain percent-escaped bytes that are not UTF-8.
    pub(super) fn local_folder(uri: &str) -> Option<PathBuf> {
        let path = uri.strip_prefix("file:")?;
        let path = match path.strip_prefix("//") {
            Some(rest) => {
                let (host, path) = rest.split_once('/')?;
                if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                    return None;
                }
                path
            }
            None => path.strip_prefix('/')?,
        };
        if path.contains(['?', '#', '\0']) {
            return None;
        }
        let mut bytes = vec![b'/'];
        let mut parts = path.split('%');
        bytes.extend_from_slice(parts.next()?.as_bytes());
        for part in parts {
            let (hex, rest) = part.split_at_checked(2)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let byte = u8::from_str_radix(hex, 16).ok()?;
            if matches!(byte, 0 | b'/') {
                return None;
            }
            bytes.push(byte);
            bytes.extend_from_slice(rest.as_bytes());
        }
        Some(OsString::from_vec(bytes).into())
    }

    pub(super) fn zenity(title: &str) -> Result<Option<PathBuf>, String> {
        let output = Command::new("zenity")
            .args(["--file-selection", "--directory", "--title", title])
            .output()
            .map_err(|error| format!(
                "Cannot open the folder window. Install xdg-desktop-portal or zenity, or start Crema with the folder's path. ({error})"
            ))?;
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(format!("Folder window failed: {}", output.status));
        }
        from_line(output.stdout)
            .map(Some)
            .ok_or_else(|| "The folder window returned an invalid path.".into())
    }

    fn from_line(mut bytes: Vec<u8>) -> Option<PathBuf> {
        // Only the final line feed belongs to Zenity. Spaces and newlines can be in the name.
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if !bytes.starts_with(b"/") || bytes.contains(&0) {
            return None;
        }
        Some(OsString::from_vec(bytes).into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::testing::TempDir;
        use std::fmt::Write;

        #[test]
        fn both_pickers_keep_the_exact_bytes_of_a_local_folder_name() {
            let dir = TempDir::new("picked");
            let name = OsString::from_vec(b"raw +%#?\xff \n".to_vec());
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            let mut uri = String::from("file://");
            for &byte in dir.path().as_os_str().as_encoded_bytes() {
                if byte == b'/' {
                    uri.push('/');
                } else {
                    write!(uri, "%{byte:02X}").unwrap();
                }
            }
            uri.push_str("/raw%20+%25%23%3F%FF%20%0A");
            assert_eq!(local_folder(&uri).as_deref(), Some(folder.as_path()));
            let mut line = folder.as_os_str().as_encoded_bytes().to_vec();
            line.push(b'\n');
            assert_eq!(from_line(line).as_deref(), Some(folder.as_path()));
            for uri in ["file://localhost/tmp", "file:/tmp", "file:///tmp"] {
                assert_eq!(local_folder(uri), Some(PathBuf::from("/tmp")));
            }
        }

        #[test]
        fn a_remote_or_malformed_selection_never_opens_a_different_local_folder() {
            for uri in [
                "https://example.org/tmp",
                "file://server/share",
                "file:relative",
                "file://",
                "file:///tmp?other",
                "file:///tmp#fragment",
                "file:///tmp%00",
                "file:///x%2Fy",
                "file:///a%ff%",
                "file:///a%ZZ",
                "file:///a%+1",
                "file:///a%猫",
            ] {
                assert_eq!(local_folder(uri), None, "{uri}");
            }
            assert_eq!(from_line(b"relative\n".to_vec()), None);
            assert_eq!(from_line(b"/a\0b\n".to_vec()), None);
        }
    }
}
