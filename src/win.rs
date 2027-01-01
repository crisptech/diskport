//! Windows: a folder is listed with one call that gives every file's id, allocation and attributes.

use super::*;

type Handle = *mut c_void;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *mut c_void, disp: u32, flags: u32, tmpl: Handle) -> Handle;
    fn CloseHandle(h: Handle) -> i32;
    fn GetFileInformationByHandleEx(h: Handle, class: i32, buf: *mut c_void, size: u32) -> i32;
    fn GetCompressedFileSizeW(name: *const u16, high: *mut u32) -> u32;
    fn GetDiskFreeSpaceW(root: *const u16, spc: *mut u32, bps: *mut u32, free: *mut u32, total: *mut u32) -> i32;
    fn GetFileAttributesExW(name: *const u16, level: i32, info: *mut c_void) -> i32;
    fn GetVolumePathNameW(name: *const u16, out: *mut u16, len: u32) -> i32;
    fn GetLastError() -> u32;
}

const FILE_LIST_DIRECTORY: u32 = 1;
const SHARE_ALL: u32 = 7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_ID_BOTH_DIRECTORY_INFO: i32 = 10;
const FILE_ID_BOTH_DIRECTORY_RESTART_INFO: i32 = 11;
const ERROR_NO_MORE_FILES: u32 = 18;
const WINDOWS_BITS: u32 = 0x00FF_FFFF;

/// A folder's path: the extended-length form, no trailing backslash.
pub type Place = String;

fn is_cloud_tag(tag: u32) -> bool {
    tag & 0xFFFF_0FFF == 0x9000_001A // IO_REPARSE_TAG_CLOUD and its sixteen variants (OneDrive)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The extended-length form (\\?\), so paths may pass 260 characters.
fn long_form(path: &str) -> String {
    let p = path.replace('/', "\\");
    if p.starts_with("\\\\?\\") {
        p
    } else if let Some(rest) = p.strip_prefix("\\\\") {
        format!("\\\\?\\UNC\\{rest}")
    } else {
        format!("\\\\?\\{p}")
    }
}

fn round_up(n: u64, unit: u64) -> u64 {
    n.div_ceil(unit) * unit
}

/// The path as given without its extended-length prefix, and the folder to list.
pub fn root(path: &str) -> (String, Place) {
    (path.trim_start_matches("\\\\?\\").to_string(), long_form(path).trim_end_matches('\\').to_string())
}

pub fn cluster_of(path: &str) -> u64 {
    let w = wide(path);
    let mut vol = vec![0u16; 1024];
    let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    unsafe {
        if GetVolumePathNameW(w.as_ptr(), vol.as_mut_ptr(), 1024) == 0 {
            return 4096;
        }
        if GetDiskFreeSpaceW(vol.as_ptr(), &mut spc, &mut bps, &mut free, &mut total) == 0 {
            return 4096;
        }
    }
    (spc as u64 * bps as u64).max(512)
}

/// GetCompressedFileSizeW: the bytes a compressed or sparse file really holds.
fn held(path: &str) -> Option<u64> {
    let w = wide(path);
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(w.as_ptr(), &mut high) };
    if low == u32::MAX && unsafe { GetLastError() } != 0 {
        return None;
    }
    Some(((high as u64) << 32) | low as u64)
}

/// FileStandardInfo's AllocationSize from the file's own record (a hard link's second name may lag in a listing).
/// Opened for attributes only, which never recalls a cloud file.
fn fresh_allocation(path: &str) -> Option<u64> {
    let w = wide(path);
    let h = unsafe { CreateFileW(w.as_ptr(), 0x80, 7, std::ptr::null_mut(), 3, 0x0200_0000 | 0x0020_0000, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut info = [0u64; 3]; // AllocationSize, EndOfFile, links + flags
    let ok = unsafe { GetFileInformationByHandleEx(h, 1, info.as_mut_ptr() as *mut c_void, 24) };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        None
    } else {
        Some(info[0])
    }
}

/// The size from the file's own record (a folder listing may lag behind for a second name of a hard link).
fn fresh_size(path: &str) -> Option<(u32, u64)> {
    let w = wide(path);
    let mut info = [0u32; 9]; // WIN32_FILE_ATTRIBUTE_DATA
    if unsafe { GetFileAttributesExW(w.as_ptr(), 0, info.as_mut_ptr() as *mut c_void) } == 0 {
        return None;
    }
    Some((info[0], ((info[7] as u64) << 32) | info[8] as u64))
}

/// What the file takes on the drive. `alloc` is NTFS's allocation size: a small file kept inside its file
/// record (resident) reports its size rounded to 8 bytes, never a whole number of clusters, and takes no
/// cluster at all, so it counts 0 (as File Explorer's "Size on disk" shows it).
fn on_disk(scan: &Scan, path: &str, logical: u64, alloc: u64, attrs: u32, tag: u32) -> (u64, u32) {
    let cloud_absent = attrs & (ATTR_RECALL_ON_DATA_ACCESS | ATTR_RECALL_ON_OPEN | ATTR_OFFLINE) != 0
        || (attrs & ATTR_REPARSE != 0 && is_cloud_tag(tag) && attrs & ATTR_RECALL_ON_DATA_ACCESS != 0);
    if cloud_absent {
        return (0, FLAG_NOT_HERE); // never opened: opening could download it
    }
    if attrs & (ATTR_COMPRESSED | ATTR_SPARSE) != 0 {
        if let Some(h) = held(path) {
            return (round_up(h, scan.cluster), 0);
        }
    }
    if !alloc.is_multiple_of(scan.cluster) && alloc < scan.cluster {
        return (0, 0); // resident: the data lives in the file record
    }
    (round_up(logical, scan.cluster), 0)
}

/// The size of a hard link's first name and what it takes, from the file's own record.
pub fn fresh(scan: &Scan, rel: &str) -> Option<(u64, u64)> {
    let full = format!("{}\\{}", scan.root, rel.replace('/', "\\"));
    let (attrs, size) = fresh_size(&full)?;
    let alloc = fresh_allocation(&full).unwrap_or(0);
    Some((size, on_disk(scan, &full, size, alloc, attrs, 0).0))
}

/// A folder's entries (None: it can't be listed).
pub fn list(scan: &Scan, path: &Place, buf: &mut [u64]) -> Option<Vec<Row>> {
    // a drive root is kept as "\?\C:"; opening needs its backslash ("\?\C:" alone is the volume)
    let w = if path.ends_with(':') { wide(&format!("{}\\", path)) } else { wide(path) };
    let h = unsafe {
        CreateFileW(w.as_ptr(), FILE_LIST_DIRECTORY, SHARE_ALL, std::ptr::null_mut(), OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut class = FILE_ID_BOTH_DIRECTORY_RESTART_INFO;
    let bytes = std::mem::size_of_val(buf) as u32;
    loop {
        let ok = unsafe { GetFileInformationByHandleEx(h, class, buf.as_mut_ptr() as *mut c_void, bytes) };
        class = FILE_ID_BOTH_DIRECTORY_INFO;
        if ok == 0 {
            if unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
                scan.errors.fetch_add(1, Ordering::Relaxed);
            }
            break;
        }
        let base = buf.as_ptr() as *const u8;
        let mut at = 0usize;
        loop {
            // FILE_ID_BOTH_DIR_INFO: next 0, write time 24, end of file 40, attributes 56, name length 60,
            // AllocationSize 48, EaSize 64 (the reparse tag on a reparse point), FileId 96, name 104
            let rd32 = |o: usize| unsafe { std::ptr::read_unaligned(base.add(at + o) as *const u32) };
            let rd64 = |o: usize| unsafe { std::ptr::read_unaligned(base.add(at + o) as *const u64) };
            let next = rd32(0) as usize;
            let name_bytes = rd32(60) as usize;
            let name16 = unsafe { std::slice::from_raw_parts(base.add(at + 104) as *const u16, name_bytes / 2) };
            if !(name16 == [b'.' as u16] || name16 == [b'.' as u16, b'.' as u16]) {
                let name = String::from_utf16_lossy(name16);
                let attrs = rd32(56);
                let tag = if attrs & ATTR_REPARSE != 0 { rd32(64) } else { 0 };
                let logical = rd64(40);
                let alloc = rd64(48);
                let mtime = rd64(24);
                let id = rd64(96);
                let is_dir = attrs & ATTR_DIRECTORY != 0;
                let link = attrs & ATTR_REPARSE != 0 && !is_cloud_tag(tag);
                if link {
                    rows.push(Row { name, path: None, logical: 0, on_disk: 0, attrs: (attrs & WINDOWS_BITS) | FLAG_LINK, id, mtime });
                } else if is_dir {
                    rows.push(Row { path: Some(format!("{path}\\{name}")), name, logical: 0, on_disk: 0, attrs: attrs & WINDOWS_BITS, id, mtime });
                } else {
                    let full = format!("{}\\{}", path, name);
                    let (disk, flag) = on_disk(scan, &full, logical, alloc, attrs, tag);
                    rows.push(Row { name, path: None, logical, on_disk: disk, attrs: (attrs & WINDOWS_BITS) | flag, id, mtime });
                }
            }
            if next == 0 {
                break;
            }
            at += next;
        }
    }
    unsafe { CloseHandle(h) };
    Some(rows)
}
