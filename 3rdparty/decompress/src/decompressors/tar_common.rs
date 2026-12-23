use std::borrow::Cow;
use std::{
    fs::{self},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

use crate::decompressors::utils::normalize_mode;
use crate::{DecompressError, ExtractOpts};
use tar::Archive;

pub fn tar_list(out: &mut Archive<Box<dyn Read>>) -> Result<Vec<String>, DecompressError> {
    Ok(out
        .entries()?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .map(tar::Entry::path)
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>())
}

/// Where an entry's name puts it: under `to`, without its first `strip` folders.
fn place(to: &Path, name: &Path, strip: usize) -> PathBuf {
    to.join(name.components().skip(strip).collect::<PathBuf>())
}

pub fn tar_extract(
    out: &mut Archive<Box<dyn Read>>,
    to: &Path,
    opts: &ExtractOpts,
) -> Result<Vec<String>, DecompressError> {
    let mut files = vec![];
    if !to.exists() {
        fs::create_dir_all(to)?;
    }

    // alternative impl: just unpack, and then mv everything back X levels
    for entry in out.entries()? {
        let entry = entry?;
        let kind = entry.header().entry_type();
        // Written as a file it would be empty, and would empty a file of the same name.
        if kind.is_symlink() {
            continue;
        }

        // strip prefixed components. this can be 0 parts, in which case strip does not happen.
        // it's done for when archives contain an enclosing folder
        //
        // because we potentially stripped a component, we may have an empty path, in which case
        // the joined target will be identical to the target folder
        // we take this approach to avoid hardcoding a check against empty ""
        let outpath = place(to, &entry.path()?, opts.strip);
        if to == outpath {
            continue;
        }

        if !(opts.filter)(outpath.as_path()) {
            continue;
        }

        let outpath: Cow<'_, Path> = (opts.map)(outpath.as_path());

        // The same file under a second name, with nothing in it here: a copy of the first, already written.
        if kind.is_hard_link() {
            let first = entry.link_name()?.unwrap_or_default();
            let first = place(to, &first, opts.strip);
            let first = (opts.map)(first.as_path());
            if (opts.filter)(&first) && first != outpath && first.is_file() {
                if !(opts.room)(fs::metadata(&first)?.len()) {
                    return Err(io::Error::from(io::ErrorKind::StorageFull).into());
                }
                if let Some(p) = outpath.parent() {
                    fs::create_dir_all(p)?;
                }
                fs::copy(&first, &outpath)?;
                files.push(outpath.to_string_lossy().to_string());
            }
            continue;
        }

        if kind != tar::EntryType::Directory {
            if let Some(p) = outpath.parent() {
                if !p.exists() {
                    fs::create_dir_all(p)?;
                }
            }

            if !(opts.room)(entry.size()) {
                return Err(io::Error::from(io::ErrorKind::StorageFull).into());
            }
            let mut outfile = fs::File::create(&outpath)?;

            #[cfg(unix)]
            let h = entry.header().mode();

            io::copy(&mut BufReader::new(entry), &mut outfile)?;
            files.push(outpath.to_string_lossy().to_string());

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(mode) = h {
                    let mode = normalize_mode(mode);
                    fs::set_permissions(&outpath, fs::Permissions::from_mode(mode))?;
                }
            }
        }
    }
    Ok(files)
}
