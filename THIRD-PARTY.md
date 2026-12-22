# Third-party notices and source status

The project is licensed under GPL-3.0-or-later. See [LICENSE](LICENSE). Original copyright and license notices remain in the source files. The npm and Cargo lockfiles record dependency versions and integrity checks.

On 2026-12-22, Egoist updated the [vendored Tauri source](tauri/vendor/tauri) to 2.13.1 and retained the local change in `src/path/init.js` that skips path initialization in frames without the Tauri plugin object. The [provenance record](tauri/vendor/tauri-provenance.json) identifies the original archive and its checksum. The original [MIT](tauri/vendor/tauri/LICENSE-MIT) and [Apache 2.0](tauri/vendor/tauri/LICENSE-APACHE-2.0) license files are included.

Public notices for Node.js, FFmpeg, yt-dlp, whisper.cpp, models and Microsoft runtime are kept under runtime/ as text; their binaries are not Git assets. Removed/internal network runtime is not part of this public source snapshot.

The existing binary source preparation gate records correspondingSourceComplete=false. Missing inputs: exact FFmpeg build/dependency sources and build recipe; delivered dependency source archives for npm/Cargo and standalone yt-dlp. This source publication does not clear that gate or claim complete corresponding source delivery for bundled executables.

The locally verified installer is therefore not uploaded in this source publication. Its version and hashes identify the tested local build only.
