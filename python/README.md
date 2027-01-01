# diskport

Finds what takes up a drive: a Python package over the diskport library (Rust). The wheel for 64-bit Windows has the library built in:

```
pip install https://github.com/crisptech/diskport/releases/download/v0.1.0/diskport-0.1.0-py3-none-win_amd64.whl
```

```python
import diskport

with diskport.Scan(r"D:\Videos") as scan:
    snap = scan.wait()
    for row in snap.children(0)[:10]:
        print(snap.name(row), snap.total_on_disk[row])
```

What it counts and how, building for Linux, and the interfaces: [github.com/crisptech/diskport](https://github.com/crisptech/diskport).
