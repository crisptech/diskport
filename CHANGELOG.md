# Changelog

## Unreleased

- When a scan is done, its progress gives the same file count and size as the totals, hard links included. Contributed by [@0xDemigod](https://github.com/0xDemigod) in [#7](https://github.com/crisptech/diskport/pull/7).
- A finished scan says whether it was cancelled: `cancelled` in the progress, `dp_scan_cancelled` in C. The C interface is now version 2; version 1's functions are unchanged. Contributed by [@0xDemigod](https://github.com/0xDemigod) in [#8](https://github.com/crisptech/diskport/pull/8).

## 2026-12-26: diskport 0.1.0, the first release: what takes up a drive

- Scans a folder or drive with many readers at once, without opening files to measure them.
- Sizes are what the drive stores: rounded up to the cluster, with compressed and sparse files reporting what they hold.
- A tiny file kept inside its NTFS file record counts 0 on disk, as File Explorer says.
- Hard links are counted once; junctions and symbolic links are listed and never followed.
- OneDrive files that are not on this PC count 0 on disk and are never downloaded.
- Rows and progress can be read while the scan runs, and a scan can be cancelled.
- A C interface and a Python package with no dependencies; no third-party crates.
- Runs on Windows and Linux; on Linux the totals equal `du`'s on the test tree.
