"""diskport: finds what takes up a drive (Python interface to diskport.dll, libdiskport.so or libdiskport.dylib).

    scan = diskport.Scan(r"D:\\Videos")      # starts at once; reading goes on in the background
    scan.progress()                          # files, folders, bytes so far, done, cancelled
    snap = scan.snapshot()                   # the rows found so far, as columns (works mid-scan)
    scan.wait(); snap = scan.snapshot()      # final: hard links settled unless cancelled

Sizes follow the drive: size on disk is rounded up to the cluster, compressed and sparse files report what they
hold, a hard-linked file counts once (at its first path in sorted order), links to other places are listed but
not followed, and cloud files whose data is not on this PC count 0 on disk and are never opened.
"""

from __future__ import annotations

import contextlib
import ctypes
import os
import sys
import threading
from array import array
from ctypes import POINTER, c_char_p, c_size_t, c_uint32, c_uint64, c_void_p
from dataclasses import dataclass
from pathlib import Path

__all__ = [
    "COMPRESSED",
    "DIRECTORY",
    "EXTRA_NAME",
    "LINK",
    "NOT_HERE",
    "SPARSE",
    "UNREADABLE",
    "DiskportError",
    "Progress",
    "Scan",
    "Snapshot",
    "dll_path",
]

API_VERSION = 2

DIRECTORY, SPARSE, REPARSE, COMPRESSED = 0x10, 0x200, 0x400, 0x800
LINK, EXTRA_NAME, UNREADABLE, NOT_HERE = 0x0100_0000, 0x0200_0000, 0x0400_0000, 0x0800_0000

(_PARENT, _LOGICAL, _ON_DISK, _ATTRS, _ID, _MTIME, _NAME_AT, _NAME_LEN,
 _TOTAL_LOGICAL, _TOTAL_ON_DISK, _TOTAL_FILES) = range(11)
_U32 = {_PARENT, _ATTRS, _NAME_AT, _NAME_LEN}


class DiskportError(RuntimeError):
    pass


def dll_path() -> Path:
    """DISKPORT_DLL if set, else the library beside this file, else the crate's release build (development)."""
    env = os.environ.get("DISKPORT_DLL")
    if env:
        return Path(env)
    here = Path(__file__).resolve().parent
    name = {"win32": "diskport.dll", "darwin": "libdiskport.dylib"}.get(sys.platform, "libdiskport.so")
    for p in (here / name, here.parent.parent / "target" / "release" / name):
        if p.exists():
            return p
    return here / name


_SIGS = {
    "dp_api_version": (c_uint32, []),
    "dp_scan_start": (c_void_p, [c_char_p, c_uint32]),
    "dp_scan_progress": (ctypes.c_int32, [c_void_p, POINTER(c_uint64)]),
    "dp_scan_wait": (ctypes.c_int32, [c_void_p]),
    "dp_scan_cancel": (ctypes.c_int32, [c_void_p]),
    "dp_scan_cancelled": (ctypes.c_int32, [c_void_p]),
    "dp_column": (c_size_t, [c_void_p, c_uint32, c_void_p, c_size_t]),
    "dp_names": (c_size_t, [c_void_p, c_void_p, c_size_t]),
    "dp_scan_free": (None, [c_void_p]),
}
_lib = None
_lib_lock = threading.Lock()


def lib() -> ctypes.CDLL:
    global _lib
    with _lib_lock:
        if _lib is None:
            d = ctypes.CDLL(str(dll_path()))
            d.dp_api_version.restype, d.dp_api_version.argtypes = _SIGS["dp_api_version"]
            version = d.dp_api_version()
            if version < API_VERSION:
                raise DiskportError(f"{dll_path()} is interface version {version}, {API_VERSION} is needed")
            for name, (res, args) in _SIGS.items():
                f = getattr(d, name)
                f.restype, f.argtypes = res, args
            _lib = d
        return _lib


@dataclass(frozen=True)
class Progress:
    files: int
    folders: int
    bytes: int
    errors: int
    done: bool
    rows: int
    cluster: int
    cancelled: bool = False


class Snapshot:
    """Rows found so far as columns (array.array, so numpy.frombuffer can view them without copying).
    Row 0 is the scanned folder; every row's parent comes before it."""

    def __init__(self, handle, rows: int):
        d = lib()
        self.rows = rows
        for col, attr in ((_PARENT, "parent"), (_LOGICAL, "logical"), (_ON_DISK, "on_disk"), (_ATTRS, "attrs"),
                          (_ID, "id"), (_MTIME, "mtime"), (_NAME_AT, "name_at"), (_NAME_LEN, "name_len"),
                          (_TOTAL_LOGICAL, "total_logical"), (_TOTAL_ON_DISK, "total_on_disk"),
                          (_TOTAL_FILES, "total_files")):
            a = array("I" if col in _U32 else "Q", bytes((4 if col in _U32 else 8) * rows))
            got = d.dp_column(handle, col, a.buffer_info()[0], rows)
            if got != rows:
                raise DiskportError(f"column {attr}: {got} rows, {rows} asked")
            setattr(self, attr, a)
        n = d.dp_names(handle, None, 0)
        buf = ctypes.create_string_buffer(n)
        d.dp_names(handle, buf, n)
        self.names = buf.raw

    def name(self, row: int) -> str:
        a = self.name_at[row]
        return self.names[a:a + self.name_len[row]].decode("utf-8", "replace")

    def is_dir(self, row: int) -> bool:
        return bool(self.attrs[row] & DIRECTORY) and not self.attrs[row] & LINK

    def rel_path(self, row: int) -> str:
        parts = []
        while row:
            parts.append(self.name(row))
            row = self.parent[row]
        return "/".join(reversed(parts))

    def children(self, row: int) -> list[int]:
        """Rows directly inside `row`, biggest on disk first (a scan over all rows: cache it for a big tree)."""
        kids = [r for r in range(1, self.rows) if self.parent[r] == row]
        size = self.total_on_disk
        return sorted(kids, key=lambda r: -size[r])


class Scan:
    def __init__(self, path: str | os.PathLike, threads: int | None = None):
        self.path = os.path.abspath(os.fspath(path))
        if not os.path.isdir(self.path):
            raise DiskportError(f"not a folder: {self.path}")
        n = threads or min(16, max(2, (os.cpu_count() or 4) // 2))
        self._h = lib().dp_scan_start((self.path + "\0").encode("utf-16-le", "surrogatepass"), n)
        if not self._h:
            raise DiskportError(f"could not start a scan of {self.path}")

    def progress(self) -> Progress:
        out = (c_uint64 * 7)()
        d, h = lib(), self._handle()
        d.dp_scan_progress(h, out)
        done = bool(out[4])
        return Progress(out[0], out[1], out[2], out[3], done, out[5], out[6], done and bool(d.dp_scan_cancelled(h)))

    def wait(self) -> Snapshot:
        lib().dp_scan_wait(self._handle())
        return self.snapshot()

    def cancel(self) -> None:
        lib().dp_scan_cancel(self._handle())

    def snapshot(self) -> Snapshot:
        return Snapshot(self._handle(), self.progress().rows)

    def close(self) -> None:
        if self._h:
            lib().dp_scan_free(self._h)
            self._h = None

    def _handle(self):
        if not self._h:
            raise DiskportError("the scan is closed")
        return self._h

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def __del__(self):
        with contextlib.suppress(Exception):  # at interpreter exit the library may already be gone
            self.close()
