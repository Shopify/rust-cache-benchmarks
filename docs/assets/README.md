# Assets

This directory holds README assets that need to be versioned with the repo
(screenshots, charts, banners) so they cannot break independently of the code.

## Currently expected files

| Path | Purpose |
|---|---|
| `benchmark-output.png` | Hero screenshot of `cargo run --release` output, referenced from the top of `README.md`. |

## How to refresh the screenshot

1. On a quiet machine matching the spec table in `README.md`, run:
   ```sh
   cargo run --release > /tmp/bench.txt
   ```
2. Take a screenshot of the rendered table (the binary uses ANSI escapes for
   colour, so a terminal screenshot is more readable than the raw text).
3. Save as `docs/assets/benchmark-output.png`. Keep it under ~500 KB; resize
   to a reasonable display width (1300\u20131600 px is fine).
4. Commit. The README link is a relative path, so no further changes needed.

Do **not** re-link the README to `github.com/user-attachments/...` URLs:
those are tied to a single uploader and disappear if the user is removed
or the upload is purged.
