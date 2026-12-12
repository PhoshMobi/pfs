/*
 * Copyright 2024-2025 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Guido Günther <agx@sigxcpu.org>
 */

use gtk::gio::prelude::*;
use gtk::{gio, glib};

macro_rules! stateful_action {
    ($actions_group:expr, $name:expr, $state:expr, $callback:expr) => {
        let simple_action = gio::SimpleAction::new_stateful($name, None, &$state.to_variant());
        simple_action.connect_activate($callback);
        $actions_group.add_action(&simple_action);
    };
    ($actions_group:expr, $name:expr, $param_type:expr, $state:expr, $callback:expr) => {
        let simple_action =
            gio::SimpleAction::new_stateful($name, $param_type, &$state.to_variant());
        simple_action.connect_activate($callback);
        $actions_group.add_action(&simple_action);
    };
}

pub(crate) use stateful_action;

pub static SPECIAL_DIRS: [(glib::UserDirectory, &str); 5] = [
    (glib::UserDirectory::Documents, "folder-documents-symbolic"),
    (glib::UserDirectory::Downloads, "folder-download-symbolic"),
    (glib::UserDirectory::Music, "folder-music-symbolic"),
    (glib::UserDirectory::Pictures, "folder-pictures-symbolic"),
    (glib::UserDirectory::Videos, "folder-videos-symbolic"),
];

pub fn folder_to_name(file: gio::File) -> String {
    let uri = file.uri();
    match uri.as_str() {
        "recent:///" => return gettextrs::gettext("Recent"),
        "trash:///" => return gettextrs::gettext("Trash"),
        _ => {}
    }

    let name = match file.path() {
        Some(path) => path
            .file_name()
            .unwrap_or_default()
            .to_str()
            .unwrap_or_default()
            .to_string(),
        None => uri.split(":").next().unwrap_or_default().to_string(),
    };

    name
}

pub fn folder_to_icon_name(file: gio::File) -> &'static str {
    let uri = file.uri();
    match uri.as_str() {
        "recent:///" => return "document-open-recent-symbolic",
        "trash:///" => return "user-trash-symbolic",
        _ => {}
    }

    let home = gio::File::for_path(glib::home_dir());
    if home.equal(&file) {
        return "user-home-symbolic";
    }

    for (dir, icon) in &SPECIAL_DIRS {
        let Some(dir) = glib::user_special_dir(*dir) else {
            continue;
        };
        let folder = gio::File::for_path(dir);

        if folder.equal(&file) {
            return icon;
        }
    }

    "folder-symbolic"
}

// Check if folder has a valid path (e.g. isn't recent:/// or trash:///
pub fn is_valid_folder(folder: Option<&gio::File>) -> bool {
    if folder.is_none() {
        return false;
    }

    folder.as_ref().unwrap().path().is_some()
}

/// A short user visible reason for a failed I/O operation
fn io_error_reason(error: &glib::Error) -> Option<String> {
    use gettextrs::gettext;
    use gio::IOErrorEnum;

    let reason = match error.kind::<IOErrorEnum>()? {
        IOErrorEnum::Exists => gettext("already exists"),
        IOErrorEnum::PermissionDenied => gettext("permission denied"),
        IOErrorEnum::FilenameTooLong => gettext("name too long"),
        // GIO reports e.g. a "/" in a name this way
        IOErrorEnum::InvalidFilename | IOErrorEnum::InvalidArgument => gettext("invalid filename"),
        _ => gettext("unexpected error"),
    };

    Some(reason)
}

/// A user visible message for a failed folder creation
pub fn create_folder_error_message(error: &glib::Error) -> String {
    use gettextrs::gettext;

    match io_error_reason(error) {
        Some(reason) => gettext("Failed to create folder: {}").replacen("{}", &reason, 1),
        None => gettext("Failed to create folder"),
    }
}

/// A user visible message for a failed rename
pub fn rename_error_message(error: &glib::Error) -> String {
    use gettextrs::gettext;

    match io_error_reason(error) {
        Some(reason) => gettext("Failed to rename: {}").replacen("{}", &reason, 1),
        None => gettext("Failed to rename"),
    }
}

/// A user visible message for a failed copy
pub fn copy_error_message(error: &glib::Error) -> String {
    use gettextrs::gettext;

    match io_error_reason(error) {
        Some(reason) => gettext("Failed to copy: {}").replacen("{}", &reason, 1),
        None => gettext("Failed to copy"),
    }
}

/// A user visible message for a failed move
pub fn move_error_message(error: &glib::Error) -> String {
    use gettextrs::gettext;

    match io_error_reason(error) {
        Some(reason) => gettext("Failed to move: {}").replacen("{}", &reason, 1),
        None => gettext("Failed to move"),
    }
}

pub fn is_schema_installed() -> bool {
    let source = gio::SettingsSchemaSource::default();
    if source.is_none() {
        return false;
    }
    let source = source.unwrap();

    source.lookup("mobi.phosh.FileSelector", true).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_copy_error_message() {
        let dir = std::env::temp_dir().join(format!("pfs-copymsg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "").unwrap();
        std::fs::write(dir.join("b"), "").unwrap();

        let err = gio::File::for_path(dir.join("a"))
            .copy(
                &gio::File::for_path(dir.join("b")),
                gio::FileCopyFlags::NONE,
                gio::Cancellable::NONE,
                None::<&mut dyn FnMut(i64, i64)>,
            )
            .unwrap_err();
        assert_eq!(copy_error_message(&err), "Failed to copy: already exists");
        assert_eq!(
            copy_error_message(&glib::Error::new(glib::FileError::Acces, "")),
            "Failed to copy"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_move_error_message() {
        let dir = std::env::temp_dir().join(format!("pfs-movemsg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "").unwrap();
        std::fs::write(dir.join("b"), "").unwrap();

        let err = gio::File::for_path(dir.join("a"))
            .move_(
                &gio::File::for_path(dir.join("b")),
                gio::FileCopyFlags::NONE,
                gio::Cancellable::NONE,
                None::<&mut dyn FnMut(i64, i64)>,
            )
            .unwrap_err();
        assert_eq!(move_error_message(&err), "Failed to move: already exists");
        assert_eq!(
            move_error_message(&glib::Error::new(glib::FileError::Acces, "")),
            "Failed to move"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rename_error_message() {
        let dir = std::env::temp_dir().join(format!("pfs-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "").unwrap();

        let err = gio::File::for_path(dir.join("a"))
            .set_display_name("a/b", gio::Cancellable::NONE)
            .unwrap_err();
        assert_eq!(
            rename_error_message(&err),
            "Failed to rename: invalid filename"
        );
        assert_eq!(
            rename_error_message(&glib::Error::new(glib::FileError::Acces, "")),
            "Failed to rename"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_create_folder_error_message() {
        let msg = |kind| create_folder_error_message(&glib::Error::new(kind, ""));

        assert_eq!(
            msg(gio::IOErrorEnum::Exists),
            "Failed to create folder: already exists"
        );
        assert_eq!(
            msg(gio::IOErrorEnum::InvalidArgument),
            "Failed to create folder: invalid filename"
        );
        assert_eq!(
            msg(gio::IOErrorEnum::Failed),
            "Failed to create folder: unexpected error"
        );
        assert_eq!(
            create_folder_error_message(&glib::Error::new(glib::FileError::Acces, "")),
            "Failed to create folder"
        );
    }
}
