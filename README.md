# diskport

Finds what takes up a drive, for programs that want to show it: a Rust library with a C interface and a small Python package, and no third-party crates. It is the scanning library behind the Space section of [Latheport](https://github.com/crisptech/Latheport).

## Install

On Windows, for Python 3.10 or newer:

```
pip install https://github.com/crisptech/diskport/releases/download/v0.1.0/diskport-0.1.0-py3-none-win_amd64.whl
```

On Linux, build it from a clone (needs Rust):

```
cargo build --release
cp target/release/libdiskport.so python/diskport/
pip install ./python
```

## Use

```python
import diskport

with diskport.Scan(r"D:\Videos") as scan:
    print(scan.progress())          # files, folders, bytes so far; done or not
    snap = scan.wait()              # final rows, as columns
    for row in snap.children(0)[:10]:
        print(snap.name(row), snap.total_on_disk[row])
```

## What it counts, and how

| case | what diskport does |
|---|---|
| Speed | Many folders are read at once. On Windows each folder is listed with one call that also returns every file's id, so no file is opened just to be measured |
| Size on disk | Rounded up to the cluster; compressed and sparse files report what they really hold |
| Tiny files | A file NTFS keeps inside its file record takes no cluster and counts 0, as File Explorer's Size on disk says |
| Hard links | Counted once, at the first of their paths in sorted order, with the file's current size |
| Junctions and symbolic links | Listed, never followed, so a link cannot double the total |
| Cloud files | A OneDrive file whose data is not on this PC counts 0 on disk and is never opened, so scanning never downloads it |
| While it runs | The rows found so far can be read at any moment; when the scan is done the totals are final |

## What it does not do

- It only reads: it deletes, moves and changes nothing.
- It does not read the NTFS master file table, so it needs no administrator rights and lists folder by folder.
- The C interface has no header file yet; the functions are listed in [docs/api.md](docs/api.md).
- macOS uses the same code as Linux but has not been built or tested.

## Requirements

- Windows 10 or newer (the wheel), or Linux (built from source; the tests pass on Ubuntu 26.04, where totals equal `du`'s).
- Python 3.10 or newer for the Python package, which has no dependencies.
- To build: Rust (stable).

The Python and C interfaces: [docs/api.md](docs/api.md). Building and testing: [CONTRIBUTING.md](CONTRIBUTING.md). Changes: [CHANGELOG.md](CHANGELOG.md).

## License

MIT, copyright Crisp Tech. See [LICENSE](LICENSE).
