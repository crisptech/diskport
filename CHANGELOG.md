# Changelog

## Unreleased

- Completed scan progress reports the same file count and logical size as the final totals, including hard links.

## 2026-12-26: diskport 0.1.0, the first release: what takes up a drive

- Scans a folder or drive with many readers at once, without opening files to measure them.
- Sizes are what the drive stores: rounded up to the cluster, with compressed and sparse files reporting what they hold.
- A tiny file kept inside its NTFS file record counts 0 on disk, as File Explorer says.
- Hard links are counted once; junctions and symbolic links are listed and never followed.
- OneDrive files that are not on this PC count 0 on disk and are never downloaded.
- Rows and progress can be read while the scan runs, and a scan can be cancelled.
- A C interface and a Python package with no dependencies; no third-party crates.
- Runs on Windows and Linux; on Linux the totals equal `du`'s on the test tree.
