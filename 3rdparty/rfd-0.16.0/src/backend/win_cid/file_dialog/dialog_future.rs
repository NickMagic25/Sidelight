use super::super::thread_future::ThreadFuture;
use super::answer::{answer, Build};
use super::dialog_ffi::IDialog;

use crate::file_handle::FileHandle;
use crate::FileDialog;

pub fn single_return_future(opt: FileDialog, build: Build) -> ThreadFuture<Option<FileHandle>> {
    ThreadFuture::new(move |data| {
        let path = answer(opt, build, IDialog::get_result)
            .ok()
            .and_then(|mut p| p.pop());
        *data = Some(path.map(FileHandle::wrap));
    })
}

pub fn multiple_return_future(
    opt: FileDialog,
    build: Build,
) -> ThreadFuture<Option<Vec<FileHandle>>> {
    ThreadFuture::new(move |data| {
        let paths = answer(opt, build, IDialog::get_results).ok();
        *data = Some(paths.map(|p| p.into_iter().map(FileHandle::wrap).collect()));
    })
}
