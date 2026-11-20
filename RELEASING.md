# Releasing

1. Set the version in `Cargo.toml` and `editors/vscode/package.json`.
2. In `LICENSE`, set "Licensed Work" to the new version and "Change Date" to four years after the release date.
   The Change Date applies to each version separately.
3. Move the `[Unreleased]` entries in `CHANGELOG.md` under the new version, and update the links at the bottom.
4. Check `THIRD_PARTY_NOTICES.md` against `cargo tree -e normal -f '{p} {l}'` and the extension's dependencies.
5. Merge to `main` with CI green, then tag: `git tag -a vX.Y.Z -m "yqlc X.Y.Z" && git push origin vX.Y.Z`.
6. Pushing the tag runs `.github/workflows/release.yml`. It creates the GitHub release with the version's CHANGELOG section as notes,
   builds `yqlc` for Linux x86_64, macOS (Apple silicon and Intel) and Windows x86_64, packages the VS Code
   extension, and uploads them with `SHA256SUMS`. To rebuild the assets of an existing tag, run the workflow by hand:
   `gh workflow run release.yml -f tag=vX.Y.Z`.
