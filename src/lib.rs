//! diskport: finds what takes up a drive. Many folders are read at once, each with one listing call that also
//! gives every file's id, so hard links are counted once without opening files. Sizes are what the drive
//! stores: compressed and sparse files ask the file system, links to other places are not followed, and
//! OneDrive files that are not on this PC are never opened (so never downloaded).
//!
//! The tree is kept as columns (parent, sizes, attributes, id, time, name), one row per file or folder. A
//! folder's row always comes before its children's, so one backwards pass adds every size into its folders.
//! The C interface (dp_*) lets the Python package read the columns while a scan is still running.

#![allow(clippy::missing_safety_doc)]

#[cfg_attr(windows, path = "win.rs")]
#[cfg_attr(not(windows), path = "unix.rs")]
mod os;

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

pub const ATTR_DIRECTORY: u32 = 0x10;
pub const ATTR_SPARSE: u32 = 0x200;
pub const ATTR_REPARSE: u32 = 0x400;
pub const ATTR_COMPRESSED: u32 = 0x800;
pub const ATTR_OFFLINE: u32 = 0x1000;
pub const ATTR_RECALL_ON_OPEN: u32 = 0x4_0000;
pub const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// Flags diskport keeps in the top byte of its own copy of the attributes (Windows does not use these bits).
pub const FLAG_LINK: u32 = 0x0100_0000; // a link to another place: shown, never followed, counts nothing
pub const FLAG_EXTRA_NAME: u32 = 0x0200_0000; // a second name of a hard-linked file: counted at its first name
pub const FLAG_UNREADABLE: u32 = 0x0400_0000; // a folder that could not be listed
pub const FLAG_NOT_HERE: u32 = 0x0800_0000; // a cloud file whose data is not on this PC

#[derive(Default)]
pub struct Tree {
    pub parent: Vec<u32>,
    pub logical: Vec<u64>,
    pub on_disk: Vec<u64>,
    pub attrs: Vec<u32>,
    pub id: Vec<u64>,
    pub mtime: Vec<u64>, // FILETIME, 100 ns since 1601
    pub name_at: Vec<u32>,
    pub name_len: Vec<u32>,
    pub names: Vec<u8>, // UTF-8, names back to back
}

impl Tree {
    #[allow(clippy::too_many_arguments)]
    fn push(&mut self, parent: u32, name: &str, logical: u64, on_disk: u64, attrs: u32, id: u64, mtime: u64) -> u32 {
        let row = self.parent.len() as u32;
        self.parent.push(parent);
        self.logical.push(logical);
        self.on_disk.push(on_disk);
        self.attrs.push(attrs);
        self.id.push(id);
        self.mtime.push(mtime);
        self.name_at.push(self.names.len() as u32);
        self.name_len.push(name.len() as u32);
        self.names.extend_from_slice(name.as_bytes());
        row
    }

    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    pub fn name(&self, row: usize) -> &str {
        let a = self.name_at[row] as usize;
        std::str::from_utf8(&self.names[a..a + self.name_len[row] as usize]).unwrap_or("")
    }

    /// The path below the scanned folder, '/' between names (row 0 is the folder itself: "").
    pub fn rel_path(&self, row: usize) -> String {
        let mut parts = Vec::new();
        let mut r = row;
        while r != 0 {
            parts.push(self.name(r));
            r = self.parent[r] as usize;
        }
        parts.reverse();
        parts.join("/")
    }

    pub fn is_dir(&self, row: usize) -> bool {
        self.attrs[row] & ATTR_DIRECTORY != 0 && self.attrs[row] & FLAG_LINK == 0
    }

    fn counts_file(&self, row: usize) -> bool {
        !self.is_dir(row) && self.attrs[row] & (FLAG_LINK | FLAG_EXTRA_NAME) == 0
    }

    /// Every folder's (logical, on disk, files) totals: one pass from the last row back to the first.
    pub fn totals(&self) -> (Vec<u64>, Vec<u64>, Vec<u64>) {
        let n = self.len();
        let (mut tl, mut td) = (self.logical.clone(), self.on_disk.clone());
        let mut tf: Vec<u64> = (0..n).map(|r| self.counts_file(r) as u64).collect();
        for r in (1..n).rev() {
            let p = self.parent[r] as usize;
            tl[p] += tl[r];
            td[p] += td[r];
            tf[p] += tf[r];
        }
        (tl, td, tf)
    }
}

/// An entry of a folder as listed: its path when it is a folder to read next.
struct Row {
    name: String,
    path: Option<os::Place>,
    logical: u64,
    on_disk: u64,
    attrs: u32,
    id: u64,
    mtime: u64,
}

struct Job {
    row: u32,
    path: os::Place,
}

struct Queue {
    jobs: VecDeque<Job>,
    busy: usize,
    stop: bool,
}

pub struct Scan {
    pub tree: Mutex<Tree>,
    queue: Mutex<Queue>,
    wake: Condvar,
    pub files: AtomicU64,
    pub folders: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    /// Rows in the tree, set under the tree's lock: progress reads it without waiting for that lock (which
    /// settling hard links holds for a second or more on a big tree).
    pub rows: AtomicU64,
    pub done: AtomicBool,
    cancel: AtomicBool,
    cancelled: AtomicBool,
    pub cluster: u64,
    #[cfg_attr(not(windows), allow(dead_code))]
    root: os::Place,
    workers: Mutex<Vec<JoinHandle<()>>>,
    finished: Mutex<bool>,
}

impl Scan {
    /// Lists one folder: adds its entries as rows and returns its subfolders to read next.
    fn list(&self, job: &Job, buf: &mut [u64]) -> Vec<Job> {
        let Some(rows) = os::list(self, &job.path, buf) else {
            self.errors.fetch_add(1, Ordering::Relaxed);
            self.tree.lock().unwrap().attrs[job.row as usize] |= FLAG_UNREADABLE;
            return Vec::new();
        };
        let mut subdirs = Vec::new();
        let (mut nfiles, mut nbytes, mut ndirs) = (0u64, 0u64, 0u64);
        {
            let mut t = self.tree.lock().unwrap();
            for Row { name, path, logical, on_disk, attrs, id, mtime } in rows {
                let row = t.push(job.row, &name, logical, on_disk, attrs, id, mtime);
                if attrs & ATTR_DIRECTORY != 0 && attrs & FLAG_LINK == 0 {
                    ndirs += 1;
                    if let Some(path) = path {
                        subdirs.push(Job { row, path });
                    }
                } else if attrs & FLAG_LINK == 0 {
                    nfiles += 1;
                    nbytes += logical;
                }
            }
            self.rows.store(t.len() as u64, Ordering::Release);
        }
        self.files.fetch_add(nfiles, Ordering::Relaxed);
        self.folders.fetch_add(ndirs, Ordering::Relaxed);
        self.bytes.fetch_add(nbytes, Ordering::Relaxed);
        subdirs
    }

    fn work(self: &Arc<Self>) {
        let mut buf = vec![0u64; 64 * 1024 / 8]; // 64 KiB, 8-byte aligned for FILE_ID_BOTH_DIR_INFO
        loop {
            let job = {
                let mut q = self.queue.lock().unwrap();
                loop {
                    if q.stop {
                        return;
                    }
                    if let Some(j) = q.jobs.pop_back() {
                        q.busy += 1;
                        break j;
                    }
                    if q.busy == 0 {
                        q.stop = true;
                        self.wake.notify_all();
                        return;
                    }
                    q = self.wake.wait(q).unwrap();
                }
            };
            let more = if self.cancel.load(Ordering::Relaxed) { Vec::new() } else { self.list(&job, &mut buf) };
            let mut q = self.queue.lock().unwrap();
            q.busy -= 1;
            let n = more.len();
            q.jobs.extend(more);
            if n > 1 {
                self.wake.notify_all();
            } else {
                self.wake.notify_one();
            }
        }
    }

    /// Hard links: every name of one file after the first (in sorted path order) counts nothing, and the first
    /// gets its size from the file itself, since a folder listing can lag for a name the file was not written
    /// through.
    /// The files are read again on `threads` threads with the tree unlocked (one by one under the lock took 1 to 2 s
    /// on a 1,000,000-file tree with 20,000 hard links).
    fn settle_links(&self, threads: usize) {
        let mut firsts: Vec<(usize, String)> = Vec::new();
        let mut t = self.tree.lock().unwrap();
        let mut ids: Vec<(u64, u32)> = (0..t.len())
            .filter(|&r| r != 0 && !t.is_dir(r) && t.attrs[r] & FLAG_LINK == 0)
            .map(|r| (t.id[r], r as u32))
            .collect();
        ids.sort_unstable();
        let mut i = 0;
        while i < ids.len() {
            let mut j = i + 1;
            while j < ids.len() && ids[j].0 == ids[i].0 {
                j += 1;
            }
            if j - i > 1 {
                let mut names: Vec<(String, u32)> = ids[i..j].iter().map(|&(_, r)| (t.rel_path(r as usize), r)).collect();
                names.sort();
                let first = names[0].1 as usize;
                firsts.push((first, names[0].0.clone()));
                for &(_, r) in &names[1..] {
                    let r = r as usize;
                    t.logical[r] = 0;
                    t.on_disk[r] = 0;
                    t.attrs[r] |= FLAG_EXTRA_NAME;
                }
            }
            i = j;
        }
        drop(t);
        let chunk = firsts.len().div_ceil(threads.clamp(1, 64)).max(1);
        let fresh: Vec<(usize, u64, u64)> = std::thread::scope(|sc| {
            let parts: Vec<_> = firsts
                .chunks(chunk)
                .map(|part| {
                    sc.spawn(move || {
                        part.iter()
                            .filter_map(|(row, rel)| os::fresh(self, rel).map(|(size, disk)| (*row, size, disk)))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            parts.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        });
        let mut t = self.tree.lock().unwrap();
        for (row, size, disk) in fresh {
            t.logical[row] = size;
            t.on_disk[row] = disk;
        }
    }
}

fn new_scan(path: &str) -> Arc<Scan> {
    let (plain, list_root) = os::root(path);
    let mut tree = Tree::default();
    let name = plain.trim_end_matches(std::path::is_separator).rsplit(std::path::is_separator).next().unwrap_or("").to_string();
    tree.push(0, &name, 0, 0, ATTR_DIRECTORY, 0, 0);
    Arc::new(Scan {
        tree: Mutex::new(tree),
        queue: Mutex::new(Queue { jobs: VecDeque::from([Job { row: 0, path: list_root.clone() }]), busy: 0, stop: false }),
        wake: Condvar::new(),
        files: AtomicU64::new(0),
        folders: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        errors: AtomicU64::new(0),
        rows: AtomicU64::new(1),
        done: AtomicBool::new(false),
        cancel: AtomicBool::new(false),
        cancelled: AtomicBool::new(false),
        cluster: os::cluster_of(&plain),
        root: list_root,
        workers: Mutex::new(Vec::new()),
        finished: Mutex::new(false),
    })
}

pub fn start(path: &str, threads: usize) -> Arc<Scan> {
    let scan = new_scan(path);
    let n = threads.clamp(1, 64);
    let mut hs = Vec::with_capacity(n);
    for _ in 0..n {
        let s = scan.clone();
        hs.push(std::thread::spawn(move || s.work()));
    }
    // a watcher finishes the scan (links settled) as soon as the workers are done, so done means final
    let s = scan.clone();
    let watcher = std::thread::spawn(move || {
        for h in hs {
            let _ = h.join();
        }
        s.finish(n, s.cancel.load(Ordering::Relaxed));
    });
    scan.workers.lock().unwrap().push(watcher);
    scan
}

impl Scan {
    fn finish(&self, threads: usize, cancelled: bool) {
        if !cancelled {
            self.settle_links(threads);
        }
        {
            let t = self.tree.lock().unwrap();
            let files = (0..t.len()).filter(|&r| t.counts_file(r)).count() as u64;
            self.files.store(files, Ordering::Relaxed);
            self.bytes.store(t.logical.iter().sum(), Ordering::Relaxed);
        }
        self.cancelled.store(cancelled, Ordering::Relaxed);
        *self.finished.lock().unwrap() = true;
        self.done.store(true, Ordering::Release);
    }

    pub fn wait(&self) {
        let hs: Vec<JoinHandle<()>> = self.workers.lock().unwrap().drain(..).collect();
        for h in hs {
            let _ = h.join();
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut q = self.queue.lock().unwrap();
        q.jobs.clear();
        self.wake.notify_all();
    }
}

// ---- C interface ----------------------------------------------------------------------------------------------

pub const API_VERSION: u32 = 2;

/// Columns dp_column copies out: u64 each unless said.
pub const COL_PARENT: u32 = 0; // u32
pub const COL_LOGICAL: u32 = 1;
pub const COL_ON_DISK: u32 = 2;
pub const COL_ATTRS: u32 = 3; // u32
pub const COL_ID: u32 = 4;
pub const COL_MTIME: u32 = 5;
pub const COL_NAME_AT: u32 = 6; // u32
pub const COL_NAME_LEN: u32 = 7; // u32
pub const COL_TOTAL_LOGICAL: u32 = 8;
pub const COL_TOTAL_ON_DISK: u32 = 9;
pub const COL_TOTAL_FILES: u32 = 10;

#[no_mangle]
pub extern "C" fn dp_api_version() -> u32 {
    API_VERSION
}

/// Starts a scan of a folder (UTF-16, NUL-ended) with `threads` readers; returns a handle for the other calls.
#[no_mangle]
pub unsafe extern "C" fn dp_scan_start(path: *const u16, threads: u32) -> *mut c_void {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let mut n = 0;
    while *path.add(n) != 0 {
        n += 1;
    }
    let p = String::from_utf16_lossy(std::slice::from_raw_parts(path, n));
    Arc::into_raw(start(&p, threads as usize)) as *mut c_void
}

unsafe fn scan_ref<'a>(h: *mut c_void) -> &'a Scan {
    &*(h as *const Scan)
}

/// Progress: [files, folders, bytes, errors, done(0/1), rows, cluster] into out[0..7].
#[no_mangle]
pub unsafe extern "C" fn dp_scan_progress(h: *mut c_void, out: *mut u64) -> i32 {
    if h.is_null() || out.is_null() {
        return -1;
    }
    let s = scan_ref(h);
    // Acquire completion before reading the final counters.
    let done = s.done.load(Ordering::Acquire);
    let rows = s.rows.load(Ordering::Acquire);
    let v = [
        s.files.load(Ordering::Relaxed),
        s.folders.load(Ordering::Relaxed),
        s.bytes.load(Ordering::Relaxed),
        s.errors.load(Ordering::Relaxed),
        done as u64,
        rows,
        s.cluster,
    ];
    std::ptr::copy_nonoverlapping(v.as_ptr(), out, v.len());
    0
}

#[no_mangle]
pub unsafe extern "C" fn dp_scan_wait(h: *mut c_void) -> i32 {
    if h.is_null() {
        return -1;
    }
    scan_ref(h).wait();
    0
}

#[no_mangle]
pub unsafe extern "C" fn dp_scan_cancel(h: *mut c_void) -> i32 {
    if h.is_null() {
        return -1;
    }
    scan_ref(h).cancel();
    0
}

/// Whether the finished scan was cancelled (1), or is still running or finished normally (0).
#[no_mangle]
pub unsafe extern "C" fn dp_scan_cancelled(h: *mut c_void) -> i32 {
    if h.is_null() {
        return -1;
    }
    let s = scan_ref(h);
    (s.done.load(Ordering::Acquire) && s.cancelled.load(Ordering::Relaxed)) as i32
}

/// Copies up to `rows` values of a column into `out` (u32 or u64 per the column); returns the rows copied.
/// Works while the scan runs: it copies the rows found so far.
#[no_mangle]
pub unsafe extern "C" fn dp_column(h: *mut c_void, col: u32, out: *mut c_void, rows: usize) -> usize {
    if h.is_null() || out.is_null() {
        return 0;
    }
    let t = scan_ref(h).tree.lock().unwrap();
    let n = rows.min(t.len());
    let put64 = |v: &[u64]| std::ptr::copy_nonoverlapping(v.as_ptr(), out as *mut u64, n);
    let put32 = |v: &[u32]| std::ptr::copy_nonoverlapping(v.as_ptr(), out as *mut u32, n);
    match col {
        COL_PARENT => put32(&t.parent),
        COL_LOGICAL => put64(&t.logical),
        COL_ON_DISK => put64(&t.on_disk),
        COL_ATTRS => put32(&t.attrs),
        COL_ID => put64(&t.id),
        COL_MTIME => put64(&t.mtime),
        COL_NAME_AT => put32(&t.name_at),
        COL_NAME_LEN => put32(&t.name_len),
        COL_TOTAL_LOGICAL | COL_TOTAL_ON_DISK | COL_TOTAL_FILES => {
            let (tl, td, tf) = t.totals();
            put64(match col {
                COL_TOTAL_LOGICAL => &tl,
                COL_TOTAL_ON_DISK => &td,
                _ => &tf,
            })
        }
        _ => return 0,
    }
    n
}

/// Copies the names (UTF-8, back to back; COL_NAME_AT/LEN index them) into `out`; returns the bytes in all.
#[no_mangle]
pub unsafe extern "C" fn dp_names(h: *mut c_void, out: *mut u8, cap: usize) -> usize {
    if h.is_null() {
        return 0;
    }
    let t = scan_ref(h).tree.lock().unwrap();
    if !out.is_null() {
        std::ptr::copy_nonoverlapping(t.names.as_ptr(), out, cap.min(t.names.len()));
    }
    t.names.len()
}

/// Ends a scan (cancelling it if it still runs) and frees it.
#[no_mangle]
pub unsafe extern "C" fn dp_scan_free(h: *mut c_void) {
    if h.is_null() {
        return;
    }
    let s = Arc::from_raw(h as *const Scan);
    s.cancel();
    s.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Progress answers while another thread holds the tree (as settling hard links does): a window polling it
    /// must never freeze. Before the row counter, this call waited for the lock and the test timed out.
    #[test]
    fn progress_does_not_wait_for_the_tree() {
        let dir = std::env::temp_dir().join(format!("diskport-progress-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("a.txt"), b"hello").unwrap();
        let scan = start(dir.to_str().unwrap(), 2);
        scan.wait();
        let held = scan.tree.lock().unwrap();
        let ptr = Arc::into_raw(scan.clone()) as usize;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut out = [0u64; 7];
            unsafe { dp_scan_progress(ptr as *mut c_void, out.as_mut_ptr()) };
            let cancelled = unsafe { dp_scan_cancelled(ptr as *mut c_void) };
            let _ = tx.send((out, cancelled));
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(held);
        let (out, cancelled) = got.expect("progress waited for the tree's lock");
        assert_eq!(cancelled, 0);
        assert_eq!(out[5], 3, "rows: the folder, sub and a.txt");
        assert_eq!(out[0], 1, "files");
        unsafe { drop(Arc::from_raw(ptr as *const Scan)) };
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancellation_before_work_is_reported_only_after_finish() {
        let dir = std::env::temp_dir().join(format!("diskport-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        let scan = new_scan(dir.to_str().unwrap());
        let h = Arc::as_ptr(&scan) as *mut c_void;
        scan.cancel();
        assert_eq!(unsafe { dp_scan_cancelled(h) }, 0);
        scan.work();
        scan.finish(1, scan.cancel.load(Ordering::Relaxed));
        assert_eq!(unsafe { dp_scan_cancelled(h) }, 1);
        assert_eq!(scan.rows.load(Ordering::Acquire), 1);
        assert_eq!(scan.bytes.load(Ordering::Relaxed), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancellation_state_matches_the_hard_link_pass() {
        let dir = std::env::temp_dir().join(format!("diskport-cancel-links-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        std::fs::hard_link(dir.join("a.txt"), dir.join("b.txt")).unwrap();
        for early in [true, false] {
            let scan = new_scan(dir.to_str().unwrap());
            let h = Arc::as_ptr(&scan) as *mut c_void;
            scan.work();
            if early {
                scan.cancel();
            }
            let cancelled = scan.cancel.load(Ordering::Relaxed);
            scan.cancel();
            assert_eq!(unsafe { dp_scan_cancelled(h) }, 0);
            scan.finish(1, cancelled);
            assert_eq!(unsafe { dp_scan_cancelled(h) }, early as i32);
            assert_eq!(scan.files.load(Ordering::Relaxed), if early { 2 } else { 1 });
            assert_eq!(scan.bytes.load(Ordering::Relaxed), if early { 10 } else { 5 });
            scan.cancel();
            assert_eq!(unsafe { dp_scan_cancelled(h) }, early as i32);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
