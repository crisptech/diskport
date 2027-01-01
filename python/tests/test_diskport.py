import os
import stat
import subprocess
import sys
import time

import pytest

import diskport


def scan(root, threads=4):
    with diskport.Scan(root, threads) as s:
        snap = s.wait()
        return snap, s.progress()


def rows_by_path(snap):
    return {snap.rel_path(r): r for r in range(1, snap.rows)}


def test_sizes_and_folder_totals(tmp_path):
    (tmp_path / "a" / "b").mkdir(parents=True)
    (tmp_path / "a" / "one.bin").write_bytes(b"x" * 5000)
    (tmp_path / "a" / "b" / "two.bin").write_bytes(b"y" * 10)
    (tmp_path / "empty").mkdir()
    (tmp_path / "zero.txt").write_bytes(b"")
    snap, prog = scan(tmp_path)
    c = prog.cluster
    rows = rows_by_path(snap)
    assert prog.done and prog.files == 3 and prog.folders == 3 and prog.errors == 0
    assert snap.logical[rows["a/one.bin"]] == 5000
    assert snap.on_disk[rows["a/one.bin"]] == -(-5000 // c) * c
    assert snap.on_disk[rows["zero.txt"]] == 0
    assert snap.total_logical[rows["a"]] == 5010
    assert prog.bytes == snap.total_logical[0] == 5010
    assert snap.total_files[rows["a"]] == 2 and snap.total_files[0] == 3
    assert snap.total_logical[rows["empty"]] == 0 and snap.is_dir(rows["empty"])
    assert snap.children(rows["a"])[0] == rows["a/one.bin"]


def test_every_folder_row_comes_before_its_children(tmp_path):
    for i in range(30):
        d = tmp_path / f"d{i % 5}" / f"e{i}"
        d.mkdir(parents=True, exist_ok=True)
        (d / "f.txt").write_bytes(b"z" * i)
    snap, _ = scan(tmp_path, threads=8)
    assert all(snap.parent[r] < r for r in range(1, snap.rows))


def test_a_hard_link_counts_once_with_the_size_written_through_its_other_name(tmp_path):
    (tmp_path / "a").mkdir()
    (tmp_path / "b").mkdir()
    first, second = tmp_path / "a" / "data.bin", tmp_path / "b" / "same.bin"
    first.write_bytes(b"q" * 1000)
    os.link(first, second)
    with open(second, "ab") as f:  # written through the second name: the first name's folder listing may lag
        f.write(b"r" * 300_000)
    snap, prog = scan(tmp_path)
    rows = rows_by_path(snap)
    assert snap.logical[rows["a/data.bin"]] == 301_000
    assert snap.logical[rows["b/same.bin"]] == 0
    assert snap.attrs[rows["b/same.bin"]] & diskport.EXTRA_NAME
    assert prog.bytes == snap.total_logical[0] == 301_000
    assert prog.files == snap.total_files[0] == 1


@pytest.mark.parametrize("threads", [1, 4])
def test_done_progress_matches_final_totals_without_waiting(tmp_path, threads):
    (tmp_path / "sub").mkdir()
    first = tmp_path / "a.bin"
    first.write_bytes(b"x" * 100_000)
    os.link(first, tmp_path / "b.bin")
    os.link(first, tmp_path / "sub" / "c.bin")
    empty = tmp_path / "empty"
    empty.touch()
    os.link(empty, tmp_path / "sub" / "empty")
    (tmp_path / "other.bin").write_bytes(b"abc")

    with diskport.Scan(tmp_path, threads) as s:
        deadline = time.monotonic() + 10
        prog = s.progress()
        while not prog.done:
            assert time.monotonic() < deadline
            time.sleep(0.001)
            prog = s.progress()
        snap = s.snapshot()
        assert prog.files == snap.total_files[0] == 3
        assert prog.bytes == snap.total_logical[0] == 100_003
        assert s.progress() == prog


def test_a_link_to_a_folder_is_listed_but_not_followed(tmp_path):
    inside = tmp_path / "real"
    inside.mkdir()
    (inside / "big.bin").write_bytes(b"b" * 50_000)
    if sys.platform == "win32":
        r = subprocess.run(["cmd", "/c", "mklink", "/J", str(tmp_path / "jump"), str(inside)], capture_output=True, check=False)
        assert r.returncode == 0
    else:
        os.symlink(inside, tmp_path / "jump")
    snap, _ = scan(tmp_path)
    rows = rows_by_path(snap)
    assert snap.attrs[rows["jump"]] & diskport.LINK
    assert not snap.is_dir(rows["jump"])
    assert "jump/big.bin" not in rows
    assert snap.total_logical[0] == 50_000


def test_unicode_and_long_paths(tmp_path):
    d = tmp_path
    for i in range(12):
        d = d / (f"folder-{i:02d}-" + "n" * 20)
    long = "\\\\?\\" if sys.platform == "win32" else ""
    os.makedirs(long + str(d))
    target = long + str(d / "été 日本 \U0001f600.txt")
    with open(target, "wb") as f:
        f.write(b"u" * 77)
    assert len(target) > 260
    snap, prog = scan(tmp_path)
    names = [snap.name(r) for r in range(snap.rows)]
    assert "été 日本 \U0001f600.txt" in names
    assert snap.total_logical[0] == 77 and prog.errors == 0


def test_a_snapshot_mid_scan_is_consistent_and_cancel_stops(tmp_path):
    for i in range(400):
        d = tmp_path / f"d{i // 20}" / f"s{i}"
        d.mkdir(parents=True)
        (d / "f").write_bytes(b"1")
    os.link(tmp_path / "d0" / "s0" / "f", tmp_path / "d0" / "s0" / "again")
    s = diskport.Scan(tmp_path, 1)
    snap = s.snapshot()  # whatever is there: parents before children, totals add up
    assert all(snap.parent[r] < r for r in range(1, snap.rows))
    s.cancel()
    last = s.wait()
    prog = s.progress()
    assert prog.done
    assert prog.files == last.total_files[0]
    assert prog.bytes == last.total_logical[0]
    s.close()
    with pytest.raises(diskport.DiskportError):
        s.progress()


def test_cancelled_progress_is_distinct_from_an_empty_scan(tmp_path):
    empty = tmp_path / "empty"
    empty.mkdir()
    with diskport.Scan(empty, 1) as scan:
        scan.wait()
        complete = scan.progress()
        assert complete.done and not complete.cancelled
        scan.cancel()
        assert scan.progress() == complete

    big = tmp_path / "big"
    big.mkdir()
    for i in range(1200):
        (big / str(i)).mkdir()
    for _ in range(3):
        with diskport.Scan(big, 1) as scan:
            scan.cancel()
            snap = scan.wait()
            progress = scan.progress()
            assert progress.done
            assert progress.files == snap.total_files[0]
            assert progress.bytes == snap.total_logical[0]
            scan.cancel()
            assert scan.progress() == progress
            if progress.cancelled:
                break
    assert progress.cancelled


def test_c_progress_keeps_its_seven_word_buffer(tmp_path):
    import ctypes

    with diskport.Scan(tmp_path, 1) as scan:
        scan.wait()
        library = diskport.lib()
        h = scan._handle()
        guard = 0xDEADBEEF
        out = (ctypes.c_uint64 * 8)(*[guard] * 8)
        assert library.dp_scan_progress(h, out) == 0
        assert out[4] == 1 and out[5] == 1 and out[7] == guard
        assert library.dp_scan_cancelled(h) == 0
        assert library.dp_scan_cancelled(None) == -1


def test_progress_still_accepts_seven_positional_arguments():
    progress = diskport.Progress(1, 2, 3, 4, True, 5, 6)
    assert not progress.cancelled


def test_v1_library_is_rejected_before_binding_v2_symbols(monkeypatch):
    class OldLibrary:
        @staticmethod
        def dp_api_version():
            return 1

    monkeypatch.setattr(diskport.ctypes, "CDLL", lambda _: OldLibrary())
    monkeypatch.setattr(diskport, "_lib", None)
    with pytest.raises(diskport.DiskportError, match="interface version 1, 2 is needed"):
        diskport.lib()


windows = pytest.mark.skipif(sys.platform != "win32", reason="NTFS")


@windows
def test_compressed_file_reports_what_it_holds(tmp_path):
    f = tmp_path / "words.txt"
    f.write_bytes(b"the same words again and again " * 20_000)
    r = subprocess.run(["compact", "/c", str(f)], capture_output=True, check=False)
    if r.returncode != 0:
        pytest.skip("compression not available on this volume")
    time.sleep(0.1)
    snap, _prog = scan(tmp_path)
    row = rows_by_path(snap)["words.txt"]
    assert snap.attrs[row] & diskport.COMPRESSED
    assert snap.on_disk[row] < snap.logical[row] // 2


def test_not_a_folder_is_refused(tmp_path):
    with pytest.raises(diskport.DiskportError):
        diskport.Scan(tmp_path / "missing")


def _allocation(path):
    """What Windows itself says is allocated (FileStandardInfo), to judge diskport by something it doesn't share."""
    import ctypes
    from ctypes import wintypes

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.CreateFileW.restype = wintypes.HANDLE
    k32.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD,
                                wintypes.DWORD, wintypes.HANDLE]
    info = (ctypes.c_longlong * 3)()
    h = k32.CreateFileW(str(path), 0x80, 7, None, 3, 0x02000000, None)
    k32.GetFileInformationByHandleEx(wintypes.HANDLE(h), 1, info, 24)
    k32.CloseHandle(wintypes.HANDLE(h))
    return info[0]


@windows
def test_a_tiny_file_kept_in_its_file_record_takes_nothing_on_disk(tmp_path):
    """NTFS keeps a small file inside its file record (its allocation is the size rounded to 8 bytes, not a
    cluster): no cluster is used, so it counts 0 on disk, as Explorer's Size on disk says; a bigger file counts its
    clusters."""
    (tmp_path / "tiny.txt").write_bytes(b"x" * 100)
    (tmp_path / "big.bin").write_bytes(b"y" * 100_000)
    snap, prog = scan(tmp_path)
    cluster = prog.cluster
    got = rows_by_path(snap)
    tiny_alloc = _allocation(tmp_path / "tiny.txt")
    assert tiny_alloc % cluster != 0, f"this drive didn't keep the tiny file in its record ({tiny_alloc})"
    assert snap.on_disk[got["tiny.txt"]] == 0
    assert snap.on_disk[got["big.bin"]] == -(-100_000 // cluster) * cluster == _allocation(tmp_path / "big.bin")
    assert snap.total_on_disk[0] == snap.on_disk[got["big.bin"]]


@pytest.mark.skipif(sys.platform == "win32", reason="Mac and Linux")
def test_the_totals_are_du_s(tmp_path):
    """What the system's own du counts: blocks held (a sparse file's holes hold none), a hard link once, a link to
    another place not followed; a name that isn't UTF-8 is shown as well as it can be, its folder read."""
    (tmp_path / "a" / "b").mkdir(parents=True)
    (tmp_path / "a" / "big.bin").write_bytes(os.urandom(700_001))
    (tmp_path / "a" / "b" / "small.txt").write_bytes(b"s" * 100)
    os.link(tmp_path / "a" / "big.bin", tmp_path / "a" / "b" / "again.bin")
    with open(tmp_path / "holes.bin", "wb") as f:
        f.seek(50_000_000)
        f.write(b"end")
    os.symlink("/usr", tmp_path / "elsewhere")
    odd = os.fsencode(tmp_path) + b"/\xff\xfeodd"
    os.mkdir(odd)
    with open(odd + b"/inside.bin", "wb") as f:
        f.write(os.urandom(30_000))
    os.sync()
    snap, prog = scan(tmp_path)
    files = [os.lstat(os.path.join(d, n)) for d, _, names in os.walk(os.fsencode(tmp_path)) for n in names]
    held = {s.st_ino: s.st_blocks * 512 for s in files if stat.S_ISREG(s.st_mode)}
    # du also counts what the folders themselves take: -S leaves them out of each other, so they are asked for apart
    folders = sum(os.lstat(d).st_blocks * 512 for d, _, _ in os.walk(os.fsencode(tmp_path)))
    link = os.lstat(tmp_path / "elsewhere").st_blocks * 512
    du = int(subprocess.run(["du", "-s", "-k", str(tmp_path)], capture_output=True, check=True).stdout.split()[0]) * 1024
    assert snap.total_on_disk[0] == sum(held.values()) == du - folders - link
    assert prog.bytes == snap.total_logical[0] == 700_001 + 100 + 50_000_003 + 30_000
    assert snap.on_disk[rows_by_path(snap)["holes.bin"]] < 100_000
    assert prog.errors == 0 and prog.files == snap.total_files[0] == 4
    mtimes = {snap.name(r): snap.mtime[r] for r in range(1, snap.rows)}
    assert abs(mtimes["small.txt"] / 1e7 - 11_644_473_600 - os.stat(tmp_path / "a" / "b" / "small.txt").st_mtime) < 1e-3
