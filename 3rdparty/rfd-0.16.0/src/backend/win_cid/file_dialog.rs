mod answer;
mod com;
pub mod dialog_ffi;
mod dialog_future;

use answer::answer;
use dialog_ffi::IDialog;
use dialog_future::{multiple_return_future, single_return_future};

use crate::backend::DialogFutureType;
use crate::FileDialog;
use crate::FileHandle;

use std::path::PathBuf;

//
// File Picker
//

use crate::backend::FilePickerDialogImpl;
impl FilePickerDialogImpl for FileDialog {
    fn pick_file(self) -> Option<PathBuf> {
        answer(self, IDialog::build_pick_file, IDialog::get_result).ok()?.pop()
    }

    fn pick_files(self) -> Option<Vec<PathBuf>> {
        answer(self, IDialog::build_pick_files, IDialog::get_results).ok()
    }
}

use crate::backend::AsyncFilePickerDialogImpl;
impl AsyncFilePickerDialogImpl for FileDialog {
    fn pick_file_async(self) -> DialogFutureType<Option<FileHandle>> {
        let ret = single_return_future(self, IDialog::build_pick_file);
        Box::pin(ret)
    }

    fn pick_files_async(self) -> DialogFutureType<Option<Vec<FileHandle>>> {
        let ret = multiple_return_future(self, IDialog::build_pick_files);
        Box::pin(ret)
    }
}

//
// Folder Picker
//

use crate::backend::FolderPickerDialogImpl;
impl FolderPickerDialogImpl for FileDialog {
    fn pick_folder(self) -> Option<PathBuf> {
        answer(self, IDialog::build_pick_folder, IDialog::get_result).ok()?.pop()
    }

    fn pick_folders(self) -> Option<Vec<PathBuf>> {
        answer(self, IDialog::build_pick_folders, IDialog::get_results).ok()
    }
}

use crate::backend::AsyncFolderPickerDialogImpl;
impl AsyncFolderPickerDialogImpl for FileDialog {
    fn pick_folder_async(self) -> DialogFutureType<Option<FileHandle>> {
        let ret = single_return_future(self, IDialog::build_pick_folder);
        Box::pin(ret)
    }

    fn pick_folders_async(self) -> DialogFutureType<Option<Vec<FileHandle>>> {
        let ret = multiple_return_future(self, IDialog::build_pick_folders);
        Box::pin(ret)
    }
}

//
// File Save
//

use crate::backend::FileSaveDialogImpl;
impl FileSaveDialogImpl for FileDialog {
    fn save_file(self) -> Option<PathBuf> {
        answer(self, IDialog::build_save_file, IDialog::get_result).ok()?.pop()
    }
}

use crate::backend::AsyncFileSaveDialogImpl;
impl AsyncFileSaveDialogImpl for FileDialog {
    fn save_file_async(self) -> DialogFutureType<Option<FileHandle>> {
        let ret = single_return_future(self, IDialog::build_save_file);
        Box::pin(ret)
    }
}
