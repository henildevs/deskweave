// SPDX-License-Identifier: GPL-3.0-only

//! Open folders on Windows, with the same functions as `dir.rs`. Nobody can rename or delete a folder that is
//! open here. But as long as it is empty, somebody who may write into it can still turn it into a link, and a
//! path through it then leads to somewhere else. So everything is reached through the open folder here, too.

use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use deskweave_core::pipe::check;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
    FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation, NtCreateFile,
    NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_CANT_ACCESS_FILE, ERROR_CANT_RESOLVE_FILENAME, ERROR_DELETE_PENDING, ERROR_DIRECTORY,
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND,
    ERROR_REPARSE_POINT_ENCOUNTERED, NTSTATUS, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
    RtlNtStatusToDosError, STATUS_DELETE_PENDING, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO,
    FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileDispositionInfo,
    FileDispositionInfoEx, FileFullDirectoryInfo, FileFullDirectoryRestartInfo,
    GetFileInformationByHandleEx, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::windows::{HELD, MARK, NO_LINK};
use crate::fsutil::when_free;

/// What is needed of a folder to list it and to open what is in it.
const LIST: u32 = FILE_LIST_DIRECTORY | FILE_TRAVERSE;
/// Others may read and write meanwhile, but not rename or delete it.
const STAYS: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const ANYBODY: u32 = STAYS | FILE_SHARE_DELETE;
/// In a tag of Windows: this stands for something else, as links and junctions do. Files of a cloud drive that
/// are not on this computer have a tag without it, and reading them brings them here.
/// <https://learn.microsoft.com/en-us/windows/win32/fileio/reparse-point-tags>
const STANDS_FOR_ANOTHER: u32 = 0x2000_0000;
/// Bytes of a listing that are asked for at once: 33 listings can be open.
const LISTING: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// With its size.
    File(u64),
    Folder,
    /// A link of any kind.
    Other,
}

#[derive(Debug)]
pub struct Dir {
    folder: File,
    /// As Windows writes it: entries that begin at multiples of 8.
    listing: Vec<u64>,
    /// Where the next entry begins. `None`: Windows has to be asked for more.
    at: Option<usize>,
    /// Whether it was asked already.
    began: bool,
    kind: Kind,
}

impl Dir {
    /// The folder that the user chose. It may be a link.
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self::list(open_folder(path)?))
    }

    /// The listing of an open folder, from its beginning.
    pub fn of(folder: &File) -> io::Result<Self> {
        Ok(Self::list(folder.try_clone()?))
    }

    fn list(folder: File) -> Self {
        Self {
            folder,
            listing: vec![0; LISTING / 8],
            at: None,
            began: false,
            kind: Kind::Other,
        }
    }

    /// A folder in this one, never through a link.
    pub fn child(&self, name: &CStr) -> io::Result<Self> {
        let is_folder = FILE_DIRECTORY_FILE;
        let child = open_at(&self.folder, name, (LIST, STAYS), FILE_OPEN, is_folder)?;
        Ok(Self::list(child))
    }

    /// What has this name in this folder, never through a link. Whether it is a file has to be asked then.
    pub fn file(&self, name: &CStr) -> io::Result<File> {
        let read = (FILE_GENERIC_READ, ANYBODY);
        open_at(&self.folder, name, read, FILE_OPEN, 0)
    }

    /// Deletes all that is in it, but not what has the name `keep`, and follows no link.
    pub fn clear(&mut self, keep: &CStr) -> io::Result<()> {
        while let Some(name) = self.next()? {
            if *name == *keep {
                continue;
            }
            if self.kind == Kind::Folder {
                self.child(&name)?.clear(c"")?;
            }
            remove(&self.folder, &name, false)?;
        }
        Ok(())
    }

    /// The next name in the listing, without `.` and `..`. `None`: that was all. A name that is no proper text
    /// gets a sign for that, and then nothing has it.
    pub fn next(&mut self) -> io::Result<Option<CString>> {
        loop {
            let Some(at) = self.at else {
                if !self.ask()? {
                    return Ok(None);
                }
                continue;
            };
            // SAFETY: Windows wrote a complete entry there: the first one at 0, and each says where the next one
            // begins. Its name follows it, with the length it says.
            let (entry, name) = unsafe {
                let entry = self
                    .listing
                    .as_ptr()
                    .byte_add(at)
                    .cast::<FILE_FULL_DIR_INFO>();
                let len = (*entry).FileNameLength as usize / 2;
                let name = (&raw const (*entry).FileName).cast::<u16>();
                (&*entry, std::slice::from_raw_parts(name, len))
            };
            let name = String::from_utf16_lossy(name);
            let has = |attribute| entry.FileAttributes & attribute != 0;
            // For these, the size of the attributes is the tag.
            let is_link =
                has(FILE_ATTRIBUTE_REPARSE_POINT) && entry.EaSize & STANDS_FOR_ANOTHER != 0;
            self.kind = match () {
                () if is_link => Kind::Other,
                () if has(FILE_ATTRIBUTE_DIRECTORY) => Kind::Folder,
                () => Kind::File(u64::try_from(entry.EndOfFile).unwrap_or(0)),
            };
            let next = entry.NextEntryOffset as usize;
            self.at = (next != 0).then_some(at + next);
            if name != "." && name != ".." {
                return Ok(Some(CString::new(name)?));
            }
        }
    }

    /// Asks Windows for the next part of the listing. `false`: there is none.
    fn ask(&mut self) -> io::Result<bool> {
        let class = match self.began {
            true => FileFullDirectoryInfo,
            false => FileFullDirectoryRestartInfo,
        };
        let (handle, to) = (self.folder.as_raw_handle(), self.listing.as_mut_ptr());
        // SAFETY: The folder is open, and `to` has room for so many bytes.
        let asked =
            unsafe { GetFileInformationByHandleEx(handle, class, to.cast(), LISTING as u32) };
        match check(asked) {
            Ok(()) => (self.began, self.at) = (true, Some(0)),
            // The second one: an empty USB stick, or the folder was deleted.
            Err(e) if is(&e, &[ERROR_NO_MORE_FILES, ERROR_FILE_NOT_FOUND]) => return Ok(false),
            Err(e) => return Err(e),
        }
        Ok(true)
    }

    /// What this name is, without opening it. Only for the one that `next` just gave.
    pub fn kind(&self, _: &CStr) -> io::Result<Kind> {
        Ok(self.kind)
    }
}

fn is(e: &io::Error, codes: &[u32]) -> bool {
    e.raw_os_error()
        .is_some_and(|code| codes.contains(&(code as u32)))
}

/// It went away, or it is a link by now, or something else that is no file and no folder.
pub fn has_gone(e: &io::Error) -> bool {
    let codes = [
        ERROR_FILE_NOT_FOUND,
        ERROR_PATH_NOT_FOUND,
        ERROR_DELETE_PENDING,
        ERROR_DIRECTORY,
        ERROR_REPARSE_POINT_ENCOUNTERED,
        ERROR_CANT_RESOLVE_FILENAME,
        ERROR_CANT_ACCESS_FILE,
    ];
    is(e, &codes)
}

fn open_path(path: &Path, access: u32, flags: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    let options = options.access_mode(access | FILE_READ_ATTRIBUTES | SYNCHRONIZE);
    let options = options.share_mode(STAYS);
    let folder = options
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(path)?;
    if !folder.metadata()?.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    Ok(folder)
}

/// Opens a folder that the user chose. It may be a link.
pub fn open_folder(path: &Path) -> io::Result<File> {
    open_path(path, LIST, 0)
}

/// Opens a folder for deleting, but not if it is a link, or if somebody holds it.
pub fn take_folder(path: &Path) -> io::Result<File> {
    open_path(path, LIST | DELETE, NO_LINK)
}

/// Makes a new folder in this one, and opens it.
pub fn make_folder(folder: &File, name: &CStr) -> io::Result<File> {
    let access = (LIST | DELETE, STAYS);
    open_at(folder, name, access, FILE_CREATE, FILE_DIRECTORY_FILE)
}

/// Makes a new file in this folder. A link is not followed, wherever it leads: the name is taken.
pub fn make_file(folder: &File, name: &CStr) -> io::Result<File> {
    open_at(folder, name, (FILE_GENERIC_WRITE, STAYS), FILE_CREATE, 0)
}

/// Like [`super::windows::mark_as_received`], for a file in this folder.
pub fn mark_as_received(folder: &File, name: &CStr) -> io::Result<()> {
    let mark = CString::new([name.to_bytes(), b":Zone.Identifier"].concat())?;
    let access = (FILE_GENERIC_WRITE, ANYBODY);
    open_at(folder, &mark, access, FILE_OPEN_IF, 0)?.write_all(MARK)
}

/// Deletes a file, an empty folder or a link, in this folder.
pub fn remove(folder: &File, name: &CStr, _is_folder: bool) -> io::Result<()> {
    let itself = FILE_OPEN_REPARSE_POINT;
    when_free(HELD, || {
        delete(&open_at(
            folder,
            name,
            (DELETE, ANYBODY),
            FILE_OPEN,
            itself,
        )?)
    })
}

/// Deletes what is open here. Its name is free at once, also if a virus scanner still reads it. Some disks do not
/// know that, and there the name stays until everybody has closed it.
pub fn delete(it: &File) -> io::Result<()> {
    let now = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    let later = FILE_DISPOSITION_INFO { DeleteFile: true };
    set(it, FileDispositionInfoEx, &now).or_else(|_| set(it, FileDispositionInfo, &later))
}

fn set<T>(it: &File, class: FILE_INFO_BY_HANDLE_CLASS, to: &T) -> io::Result<()> {
    let (to, size) = (std::ptr::from_ref(to).cast(), size_of::<T>() as u32);
    // SAFETY: It is open, and each caller gives the type that belongs to its class.
    check(unsafe { SetFileInformationByHandle(it.as_raw_handle(), class, to, size) })
}

/// Gives what is open here another name in its folder. Never replaces anything: a taken name is an error.
pub fn rename(it: &File, name: &str) -> io::Result<()> {
    let name: Vec<u16> = name.encode_utf16().collect();
    let size = size_of::<FILE_RENAME_INFORMATION>() + name.len() * 2;
    let mut new = vec![0_u64; size.div_ceil(8)];
    let info = new.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: `new` has room for the fields and the name behind them, and zeros in the others mean: do not
    // replace, and stay in this folder. The file is open.
    let code = unsafe {
        (*info).FileNameLength = name.len() as u32 * 2;
        let to = (&raw mut (*info).FileName).cast::<u16>();
        to.copy_from_nonoverlapping(name.as_ptr(), name.len());
        let (it, info) = (it.as_raw_handle(), info.cast_const().cast());
        NtSetInformationFile(
            it,
            &raw mut status,
            info,
            size as u32,
            FileRenameInformation,
        )
    };
    result(code)
}

/// `access`: what is asked for, and what others may do meanwhile. `how`: whether it has to be new.
/// The name is one part of a path. If it is a link, or this folder became one, that is an error.
fn open_at(
    folder: &File,
    name: &CStr,
    access: (u32, u32),
    how: u32,
    options: u32,
) -> io::Result<File> {
    let name = name.to_str().map_err(io::Error::other)?;
    let mut name: Vec<u16> = name.encode_utf16().collect();
    let bytes = u16::try_from(name.len() * 2).map_err(io::Error::other)?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_mut_ptr(),
    };
    let what = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: folder.as_raw_handle(),
        ObjectName: &raw const name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let (access, others) = access;
    let (mut handle, mut status) = (null_mut(), IO_STATUS_BLOCK::default());
    // SAFETY: The folder is open, and all that this points to lives until the end of the call.
    let code = unsafe {
        NtCreateFile(
            &raw mut handle,
            access | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &raw const what,
            &raw mut status,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            others,
            how,
            options | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    result(code)?;
    // SAFETY: Windows just gave it to us, and to nobody else.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn result(code: NTSTATUS) -> io::Result<()> {
    let error = match code {
        0.. => return Ok(()),
        // Windows would call it "access denied".
        STATUS_DELETE_PENDING => ERROR_DELETE_PENDING,
        // SAFETY: It only looks into a table.
        _ => unsafe { RtlNtStatusToDosError(code) },
    };
    Err(io::Error::from_raw_os_error(error as i32))
}
