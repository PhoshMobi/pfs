/*
 * Copyright 2024-2025 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Guido Günther <agx@sigxcpu.org>
 */

use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::Properties;
use gtk::{gio, glib, CompositeTemplate};
use std::cell::{Cell, RefCell};

use crate::{
    config::LOG_DOMAIN,
    dir_view::ThumbnailMode,
    file_props::FileProps,
    file_selector::{FileSelector, FileSelectorBuilder, FileSelectorMode},
    util,
};

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate, Properties)]
    #[template(resource = "/mobi/phosh/FileSelector/grid-item.ui")]
    #[properties(wrapper_type = super::GridItem)]
    pub struct GridItem {
        #[template_child]
        pub icon: TemplateChild<gtk::Image>,

        #[template_child]
        pub label: TemplateChild<gtk::Label>,

        #[template_child]
        pub context_menu: TemplateChild<gtk::PopoverMenu>,

        #[template_child]
        pub context_menu_model: TemplateChild<gio::Menu>,

        #[property(get, set = Self::set_fileinfo)]
        pub fileinfo: RefCell<Option<gio::FileInfo>>,

        #[property(get, set)]
        icon_size: Cell<u32>,

        #[property(get, set = Self::set_thumbnail_mode, builder(ThumbnailMode::default()))]
        pub thumbnail_mode: RefCell<ThumbnailMode>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GridItem {
        const NAME: &'static str = "PfsGridItem";
        type Type = super::GridItem;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_instance_callbacks();

            klass.install_action("grid-item.show-property", None, move |item, _, _| {
                item.show_properties();
            });
            klass.install_action("grid-item.copy-name", None, move |item, _, _| {
                item.copy_to_clipboard();
            });
            klass.install_action("grid-item.add-bookmark", None, move |item, _, _| {
                item.add_bookmark();
            });
            klass.install_action("grid-item.del-bookmark", None, move |item, _, _| {
                item.del_bookmark();
            });
            klass.install_action("grid-item.copy", None, move |item, _, _| {
                item.transfer_dialog(Transfer::Copy);
            });
            klass.install_action("grid-item.move", None, move |item, _, _| {
                item.transfer_dialog(Transfer::Move);
            });
            klass.install_action("grid-item.rename", None, move |item, _, _| {
                item.rename_dialog();
            });
            klass.install_action("grid-item.delete", None, move |item, _, _| {
                item.confirm_delete();
            });
            klass.install_action("grid-item.new-folder", None, move |item, _, _| {
                item.get_file_selector().new_folder_dialog();
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl GridItem {
        fn update_image(&self) {
            let mut have_thumbnail = false;

            let borrowed = self.fileinfo.borrow();
            let Some(info) = borrowed.as_ref() else {
                return;
            };
            if *self.thumbnail_mode.borrow() != ThumbnailMode::Never {
                if let Some(path) = info.attribute_byte_string("thumbnail::path") {
                    let valid = info.boolean("thumbnail::is-valid");
                    if valid {
                        self.icon.set_from_file(Some(path));
                        have_thumbnail = true;
                    }
                }
            }

            if !have_thumbnail {
                if let Some(icon) = info.icon() {
                    self.icon.set_from_gicon(&icon);
                }
            }
        }

        fn set_fileinfo(&self, info: gio::FileInfo) {
            self.label.set_label(&info.display_name());

            *self.fileinfo.borrow_mut() = Some(info);
            self.update_image();
        }

        fn set_thumbnail_mode(&self, mode: ThumbnailMode) {
            if *self.thumbnail_mode.borrow() == mode {
                return;
            }

            self.thumbnail_mode.replace(mode);
            self.update_image();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for GridItem {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_icon_size(32);
        }

        fn dispose(&self) {
            if self.context_menu.parent().is_some() {
                self.context_menu.unparent();
            }
        }
    }

    impl WidgetImpl for GridItem {}
    impl BinImpl for GridItem {}
}

glib::wrapper! {
    pub struct GridItem(ObjectSubclass<imp::GridItem>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for GridItem {
    fn default() -> Self {
        glib::Object::new::<Self>()
    }
}

/// Deletes `file`. Directories are removed together with their content.
fn delete_recursive(file: &gio::File) -> Result<(), glib::Error> {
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
enum Transfer {
    Copy,
    Move,
}

/// Copies or moves `sources` into `target_dir`. Never overwrites.
///
/// Returns the errors of the files that couldn't be transferred.
fn transfer_files(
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

#[gtk::template_callbacks]
impl GridItem {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_thumbnail(&self, path: String) {
        let imp = self.imp();

        if *imp.thumbnail_mode.borrow() != ThumbnailMode::Never {
            imp.icon.set_from_file(Some(path));
        }
    }

    fn get_file_selector(&self) -> FileSelector {
        self.root()
            .and_then(|w| w.downcast_ref::<FileSelector>().cloned())
            .expect("FileSelector must be at the root")
    }

    fn get_file(&self) -> gio::File {
        let imp = self.imp();
        let fileinfo = imp.fileinfo.borrow();
        let info = fileinfo.as_ref().unwrap();
        info.attribute_object("standard::file")
            .unwrap()
            .downcast::<gio::File>()
            .unwrap()
    }

    fn show_properties(&self) {
        let file = self.get_file();
        let uri = file.uri();
        glib::g_debug!(LOG_DOMAIN, "Showing properties for {uri}");

        let file_props = FileProps::builder().file(&file).build();

        file_props.set_transient_for(Some(&self.get_file_selector()));
        file_props.present();
    }

    fn copy_to_clipboard(&self) {
        let imp = self.imp();

        let filename = imp.label.text();

        self.clipboard().set_text(&filename);

        let toast_message = gettextrs::gettext("Copied to clipboard");
        let toast = adw::Toast::builder()
            .title(&toast_message)
            .timeout(2)
            .build();

        self.get_file_selector().show_toast(toast);
    }

    fn add_bookmark(&self) {
        let file = self.get_file();
        let uri = file.uri();
        let file_selector = self.get_file_selector();

        file_selector.add_bookmark(&uri);

        let toast_message = gettextrs::gettext("Added to bookmarks");
        let toast = adw::Toast::builder()
            .title(&toast_message)
            .timeout(2)
            .build();

        file_selector.show_toast(toast);
    }

    fn del_bookmark(&self) {
        let file = self.get_file();
        let uri = file.uri();
        let file_selector = self.get_file_selector();

        file_selector.del_bookmark(&uri);

        let toast_message = gettextrs::gettext("Removed from bookmarks");
        let toast = adw::Toast::builder()
            .title(&toast_message)
            .timeout(2)
            .build();

        file_selector.show_toast(toast);
    }

    fn transfer_dialog(&self, transfer: Transfer) {
        let file_selector = self.get_file_selector();
        let file = self.get_file();

        let sources: Vec<gio::File> = if file_selector.selecting_multiple() {
            let uris = file_selector.selected().unwrap_or_default();
            uris.iter().map(|uri| gio::File::for_uri(uri)).collect()
        } else {
            vec![file.clone()]
        };
        if sources.is_empty() {
            return;
        }

        let (title, accept_label) = match transfer {
            Transfer::Copy => (gettextrs::gettext("Copy to"), gettextrs::gettext("Copy")),
            Transfer::Move => (gettextrs::gettext("Move to"), gettextrs::gettext("Move")),
        };
        let mut picker = FileSelectorBuilder::new()
            .title(&title)
            .accept_label(&accept_label);
        if let Some(parent) = file.parent() {
            picker = picker.current_folder(parent);
        }
        let picker = picker.build();

        picker.set_mode(FileSelectorMode::SaveFiles);
        picker.set_transient_for(Some(&file_selector));
        picker.set_modal(true);

        picker.connect_closure(
            "done",
            false,
            glib::closure_local!(
                #[weak]
                file_selector,
                move |picker: FileSelector, success: bool| {
                    let Some(target) = picker
                        .selected()
                        .and_then(|uris| uris.into_iter().next())
                        .filter(|_| success)
                    else {
                        return;
                    };

                    Self::transfer(
                        &file_selector,
                        transfer,
                        sources.clone(),
                        gio::File::for_uri(&target),
                    );
                }
            ),
        );
        picker.present();
    }

    fn transfer(
        file_selector: &FileSelector,
        transfer: Transfer,
        sources: Vec<gio::File>,
        target_dir: gio::File,
    ) {
        glib::g_debug!(
            LOG_DOMAIN,
            "{transfer:?} {} file(s) to {}",
            sources.len(),
            target_dir.uri()
        );

        glib::spawn_future_local(glib::clone!(
            #[weak]
            file_selector,
            async move {
                let total = sources.len();
                let errors =
                    gio::spawn_blocking(move || transfer_files(transfer, &sources, &target_dir))
                        .await
                        .unwrap_or_else(|_| {
                            vec![glib::Error::new(gio::IOErrorEnum::Failed, "panicked")]
                        });
                for e in &errors {
                    glib::g_warning!(LOG_DOMAIN, "{transfer:?} failed: {e}");
                }

                let message = match (errors.as_slice(), transfer) {
                    ([], Transfer::Copy) => gettextrs::gettext("Copied"),
                    ([], Transfer::Move) => gettextrs::gettext("Moved"),
                    ([e], Transfer::Copy) if total == 1 => util::copy_error_message(e),
                    ([e], Transfer::Move) if total == 1 => util::move_error_message(e),
                    (_, Transfer::Copy) => gettextrs::ngettext(
                        "Failed to copy {} of {} file",
                        "Failed to copy {} of {} files",
                        total as u32,
                    )
                    .replacen("{}", &errors.len().to_string(), 1)
                    .replacen("{}", &total.to_string(), 1),
                    (_, Transfer::Move) => gettextrs::ngettext(
                        "Failed to move {} of {} file",
                        "Failed to move {} of {} files",
                        total as u32,
                    )
                    .replacen("{}", &errors.len().to_string(), 1)
                    .replacen("{}", &total.to_string(), 1),
                };

                let toast = adw::Toast::builder().title(&message).timeout(2).build();
                file_selector.show_toast(toast);
            }
        ));
    }

    fn rename_dialog(&self) {
        let file_selector = self.get_file_selector();
        let file = self.get_file();
        let name = self.imp().label.text();

        let entry = gtk::Entry::builder()
            .text(name.clone())
            .activates_default(true)
            .build();

        let dialog = adw::AlertDialog::builder()
            .heading(gettextrs::gettext("Rename"))
            .extra_child(&entry)
            .close_response("cancel")
            .default_response("rename")
            .build();

        dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
        dialog.add_response("rename", &gettextrs::gettext("_Rename"));
        dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("rename", false);

        entry.connect_changed(glib::clone!(
            #[weak]
            dialog,
            #[strong]
            file,
            #[strong]
            name,
            move |entry| {
                let new_name = entry.text();
                let exists = new_name != name
                    && file.parent().is_some_and(|dir| {
                        dir.child(new_name.as_str())
                            .query_exists(gio::Cancellable::NONE)
                    });

                if exists {
                    entry.add_css_class("warning");
                    dialog.set_body(&gettextrs::gettext("Name already exists"));
                } else {
                    entry.remove_css_class("warning");
                    dialog.set_body("");
                }
                dialog.set_response_enabled(
                    "rename",
                    !new_name.is_empty() && new_name != name && !exists,
                );
            }
        ));

        dialog.choose(
            Some(&file_selector),
            None::<&gio::Cancellable>,
            glib::clone!(
                #[weak]
                file_selector,
                move |response| {
                    if response == "rename" {
                        Self::rename(&file_selector, &file, &entry.text());
                    }
                }
            ),
        );
    }

    fn rename(file_selector: &FileSelector, file: &gio::File, new_name: &str) {
        glib::g_debug!(LOG_DOMAIN, "Renaming {} to {new_name}", file.uri());

        file.set_display_name_async(
            new_name,
            glib::Priority::DEFAULT,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak]
                file_selector,
                move |result| {
                    let Err(e) = result else {
                        return;
                    };

                    glib::g_warning!(LOG_DOMAIN, "Failed to rename: {e}");
                    let toast = adw::Toast::builder()
                        .title(util::rename_error_message(&e))
                        .timeout(2)
                        .build();
                    file_selector.show_toast(toast);
                }
            ),
        );
    }

    fn confirm_delete(&self) {
        let file_selector = self.get_file_selector();
        let uri = self.get_file().uri();
        let name = self.imp().label.text();
        let body = gettextrs::gettext("Do you really want to remove {}?").replacen("{}", &name, 1);

        let dialog = adw::AlertDialog::builder()
            .title(gettextrs::gettext("Delete?"))
            .body(&body)
            .close_response("cancel")
            .default_response("cancel")
            .build();

        dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
        dialog.add_response("delete", &gettextrs::gettext("_Delete"));
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);

        dialog.choose(
            Some(&file_selector.clone()),
            None::<&gio::Cancellable>,
            move |response| {
                if response == "delete" {
                    Self::delete(file_selector, uri.to_string(), name.to_string());
                }
            },
        );
    }

    fn delete(file_selector: FileSelector, uri: String, name: String) {
        glib::g_debug!(LOG_DOMAIN, "Deleting {uri}");

        // The grid item might get recycled meanwhile so don't hold on to it
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || delete_recursive(&gio::File::for_uri(&uri)))
                .await
                .unwrap_or_else(|_| Err(glib::Error::new(gio::IOErrorEnum::Failed, "panicked")));

            let message = match result {
                Ok(()) => gettextrs::gettext("Deleted"),
                Err(e) => {
                    glib::g_warning!(LOG_DOMAIN, "Failed to delete {name}: {e}");
                    gettextrs::gettext("Failed to delete {}").replacen("{}", &name, 1)
                }
            };

            let toast = adw::Toast::builder().title(&message).timeout(2).build();
            file_selector.show_toast(toast);
        });
    }

    fn show_context_menu(&self, x: f64, y: f64) {
        let fs = self.get_file_selector();

        self.action_set_enabled("grid-item.show-property", fs.is_file_manager());
        self.action_set_enabled("grid-item.rename", fs.is_file_manager());
        self.action_set_enabled(
            "grid-item.delete",
            fs.is_file_manager() && !fs.selecting_multiple(),
        );
        self.action_set_enabled(
            "grid-item.new-folder",
            fs.is_file_manager() && fs.can_write(),
        );

        let imp = self.imp();
        let popover = &imp.context_menu;

        let fileinfo = imp.fileinfo.borrow();
        let info = fileinfo.as_ref().unwrap();
        let file = self.get_file();
        let uri = file.uri();

        // Folders can't be copied or moved yet
        let can_transfer = fs.is_file_manager()
            && if fs.selecting_multiple() {
                fs.selected().is_some()
            } else {
                info.file_type() != gio::FileType::Directory
            };
        self.action_set_enabled("grid-item.copy", can_transfer);
        self.action_set_enabled("grid-item.move", can_transfer);

        let mut add_bookmark = false;
        let mut del_bookmark = false;
        if fs.is_bookmarks_available() && info.file_type() == gio::FileType::Directory {
            if fs.is_bookmark(&uri) {
                del_bookmark = true;
            } else {
                add_bookmark = true;
            }
        }
        self.action_set_enabled("grid-item.add-bookmark", add_bookmark);
        self.action_set_enabled("grid-item.del-bookmark", del_bookmark);

        popover.unparent();
        popover.set_parent(self);
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.popup();
    }

    #[template_callback]
    fn on_long_press_pressed(&self, x: f64, y: f64) {
        self.show_context_menu(x, y);
    }

    #[template_callback]
    fn on_right_click_pressed(&self, _n_press: i32, x: f64, y: f64) {
        self.show_context_menu(x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
