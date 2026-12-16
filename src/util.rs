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

/// Deletes `file`. Directories are removed together with their content.
pub fn delete_recursive(file: &gio::File) -> Result<(), glib::Error> {
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;

    if file.query_file_type(flags, gio::Cancellable::NONE) == gio::FileType::Directory {
        for info in file.enumerate_children("standard::name", flags, gio::Cancellable::NONE)? {
            delete_recursive(&file.child(info?.name()))?;
        }
    }

    file.delete(gio::Cancellable::NONE)
}

/// What to do with the files when they're sent to another folder
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Copy,
    Move,
}

/// Copies or moves `sources` into `target_dir`. Never overwrites.
///
/// Returns the errors of the files that couldn't be transferred.
pub fn transfer_files(
    transfer: Transfer,
    sources: &[gio::File],
    target_dir: &gio::File,
) -> Vec<glib::Error> {
    let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS;

    sources
        .iter()
        .filter_map(|source| {
            let dest = target_dir.child(source.basename()?);
            match transfer {
                Transfer::Copy => source.copy(
                    &dest,
                    flags,
                    gio::Cancellable::NONE,
                    None::<&mut dyn FnMut(i64, i64)>,
                ),
                Transfer::Move => source.move_(
                    &dest,
                    flags,
                    gio::Cancellable::NONE,
                    None::<&mut dyn FnMut(i64, i64)>,
                ),
            }
            .err()
        })
        .collect()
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

    #[test]
    fn test_copy_files() {
        let base = std::env::temp_dir().join(format!("pfs-copy-{}", std::process::id()));
        let outside = base.join("outside");
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(src.join("dir")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), "a").unwrap();
        std::fs::write(src.join("b.txt"), "b").unwrap();
        // Must be copied as link, not followed
        std::os::unix::fs::symlink(&outside, src.join("link")).unwrap();

        let files = |names: &[&str]| -> Vec<gio::File> {
            names
                .iter()
                .map(|name| gio::File::for_path(src.join(name)))
                .collect()
        };
        let target = gio::File::for_path(&dst);

        let errors = transfer_files(Transfer::Copy, &files(&["a.txt", "b.txt", "link"]), &target);
        assert!(errors.is_empty());
        assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(dst.join("b.txt")).unwrap(), "b");
        assert!(std::fs::symlink_metadata(dst.join("link"))
            .unwrap()
            .is_symlink());
        // The source is untouched
        assert!(src.join("a.txt").exists());

        // Never overwrite but carry on with the other files
        std::fs::write(dst.join("a.txt"), "old").unwrap();
        std::fs::remove_file(dst.join("b.txt")).unwrap();
        let errors = transfer_files(Transfer::Copy, &files(&["a.txt", "b.txt"]), &target);
        assert_eq!(errors.len(), 1);
        assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(dst.join("b.txt")).unwrap(), "b");

        // Copying onto itself must not truncate
        let errors = transfer_files(
            Transfer::Copy,
            &files(&["a.txt"]),
            &gio::File::for_path(&src),
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(std::fs::read_to_string(src.join("a.txt")).unwrap(), "a");

        // Folders aren't supported
        assert_eq!(
            transfer_files(Transfer::Copy, &files(&["dir"]), &target).len(),
            1
        );
        assert!(!dst.join("dir").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_move_files() {
        let base = std::env::temp_dir().join(format!("pfs-move-{}", std::process::id()));
        let outside = base.join("outside");
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        std::fs::write(src.join("a.txt"), "a").unwrap();
        std::fs::write(src.join("b.txt"), "b").unwrap();
        // Must be moved as link, not followed
        std::os::unix::fs::symlink(&outside, src.join("link")).unwrap();

        let files = |names: &[&str]| -> Vec<gio::File> {
            names
                .iter()
                .map(|name| gio::File::for_path(src.join(name)))
                .collect()
        };
        let target = gio::File::for_path(&dst);

        let errors = transfer_files(Transfer::Move, &files(&["a.txt", "link"]), &target);
        assert!(errors.is_empty());
        assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "a");
        assert!(std::fs::symlink_metadata(dst.join("link"))
            .unwrap()
            .is_symlink());
        assert!(!src.join("a.txt").exists());
        assert!(std::fs::symlink_metadata(src.join("link")).is_err());
        assert!(outside.join("keep.txt").exists());

        // Never overwrite but carry on with the other files, keep what wasn't moved
        std::fs::write(src.join("a.txt"), "new").unwrap();
        let errors = transfer_files(Transfer::Move, &files(&["a.txt", "b.txt"]), &target);
        assert_eq!(errors.len(), 1);
        assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(src.join("a.txt")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dst.join("b.txt")).unwrap(), "b");
        assert!(!src.join("b.txt").exists());

        // Moving onto itself must not lose the file
        let errors = transfer_files(
            Transfer::Move,
            &files(&["a.txt"]),
            &gio::File::for_path(&src),
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(std::fs::read_to_string(src.join("a.txt")).unwrap(), "new");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_delete_recursive() {
        let base = std::env::temp_dir().join(format!("pfs-delete-{}", std::process::id()));
        let outside = base.join("outside");
        let victim = base.join("victim");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(victim.join("sub/subsub")).unwrap();
        std::fs::write(outside.join("keep.txt"), "").unwrap();
        std::fs::write(victim.join("a.txt"), "").unwrap();
        std::fs::write(victim.join("sub/subsub/b.txt"), "").unwrap();
        // Must be removed as link, not followed
        std::os::unix::fs::symlink(&outside, victim.join("link")).unwrap();

        delete_recursive(&gio::File::for_path(&victim)).unwrap();

        assert!(!victim.exists());
        assert!(outside.join("keep.txt").exists());

        delete_recursive(&gio::File::for_path(outside.join("keep.txt"))).unwrap();
        assert!(!outside.join("keep.txt").exists());
        assert!(delete_recursive(&gio::File::for_path(&victim)).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }
}
