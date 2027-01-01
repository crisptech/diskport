# Contributing

Bug reports and fixes are welcome.

## Reporting a bug

Open an issue saying what diskport counted, what you expected and how you checked it, with the system and the drive's file system. Leave out file names you don't want public. Security problems go through [SECURITY.md](SECURITY.md) instead, not a public issue.

## Making a change

```
cargo build --release
cargo test --release
cargo clippy --release --all-targets -- -D warnings
```

The Python tests need the library built, `pytest`, and the package on the path. In PowerShell:

```
$env:PYTHONPATH = "python"; python -m pytest -q python/tests
```

and `ruff check .` for the Python code.

GitHub Actions runs `ruff`, `clippy` and the tests (Windows and Ubuntu) on every push and pull request.

- Keep the Rust library free of third-party crates.
- A scan only reads. Never open a cloud file's data, and never follow a link.
- A change to how sizes are counted needs a test that checks it on real files.
- Add a line to [CHANGELOG.md](CHANGELOG.md) for anything a user would notice.

## License

By contributing, you agree that your contribution is licensed under the [MIT License](LICENSE).
