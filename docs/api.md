# Interfaces

## Python

`diskport.Scan(path, threads=None)` starts a scan at once; reading goes on in the background. By default it uses half the logical processors, at least 2 and at most 16.

| call | what it does |
|---|---|
| `scan.progress()` | `files`, `folders`, `bytes`, `errors`, `done`, `rows`, `cluster`, `cancelled` so far |
| `scan.snapshot()` | the rows found so far |
| `scan.wait()` | waits for the end, returns the final rows |
| `scan.cancel()` | stops the scan |
| `scan.close()` | frees it (also done by `with`) |

Until `done` is true, the progress counts are estimates and need not agree with a snapshot. Once `done` is true, its `files` and `bytes` equal the root row's `total_files[0]` and `total_logical[0]`, including a cancelled scan's partial result. Hard links are settled at the end of a full scan. A cancelled scan sets `cancelled` when `done` becomes true and returns the partial rows, without settling hard links. A cancellation requested after hard-link settlement begins does not mark a fully finished scan as cancelled.

A `Snapshot` holds one row per file or folder as columns (`parent`, `logical`, `on_disk`, `attrs`, `id`, `mtime`, `total_logical`, `total_on_disk`, `total_files`), as `array.array`, so `numpy.frombuffer` can view them without a copy. Row 0 is the scanned folder, and every row's parent comes before it. `name(row)`, `is_dir(row)`, `rel_path(row)` and `children(row)` (biggest on disk first) read them. `mtime` is a Windows FILETIME (100 ns since 1601).

`attrs` holds the file attributes plus four flags: `LINK` (a link, not followed), `EXTRA_NAME` (a later name of a hard-linked file, counted at its first), `UNREADABLE` (a folder that could not be listed) and `NOT_HERE` (a cloud file whose data is not on this PC).

The package loads the library named by `DISKPORT_DLL`, else the one beside the package, else `target/release` in a clone.

## C

The library is `diskport.dll` on Windows, `libdiskport.so` on Linux and `libdiskport.dylib` on macOS. The interface version is 2. The version 1 functions, including the seven-element progress array, are unchanged.

| function | what it does |
|---|---|
| `uint32_t dp_api_version(void)` | the interface version |
| `void *dp_scan_start(const uint16_t *path, uint32_t threads)` | starts a scan of a folder; `path` is UTF-16, ended by 0, on every system |
| `int32_t dp_scan_progress(void *scan, uint64_t out[7])` | files, folders, bytes, errors, done (0 or 1), rows, cluster |
| `int32_t dp_scan_wait(void *scan)` | waits for the end |
| `int32_t dp_scan_cancel(void *scan)` | stops the scan |
| `int32_t dp_scan_cancelled(void *scan)` | 1 if finished and cancelled, 0 if running or finished normally, −1 for a null handle |
| `size_t dp_column(void *scan, uint32_t column, void *out, size_t rows)` | copies up to `rows` values of a column; returns the rows copied |
| `size_t dp_names(void *scan, uint8_t *out, size_t cap)` | copies the names (UTF-8, back to back); returns their total length |
| `void dp_scan_free(void *scan)` | cancels if needed and frees |

Columns: 0 parent, 1 logical size, 2 size on disk, 3 attributes, 4 file id, 5 modified time, 6 name offset, 7 name length, 8 total logical size, 9 total size on disk, 10 total files. Columns 0, 3, 6 and 7 are `uint32_t`; the others are `uint64_t`.

On Linux, folders on another mounted file system are listed as links and not entered.
