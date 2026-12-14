---
name: interactive-cli-pr
description: Prepare and update cfspeedtest pull requests that change interactive CLI output. Write the PR description in plain English and attach an inline terminal GIF recorded from the actual build. Use for progress, tables, terminal diagnostics, and other human-readable CLI changes.
---

# Interactive CLI pull requests

Every PR that changes what users see in an interactive `cfspeedtest` run should include an inline **Terminal preview**. Record the current PR build and refresh the attachment whenever the visible behavior changes. A text mockup is useful for comparing designs, but is not a replacement for the recording in the PR.

## Prepare the PR

1. Start a new change from the latest target branch rather than reviving an old patch. For an existing PR, keep working on its branch. Leave unrelated local edits alone.
2. Keep the patch focused on the visible behavior. Check the live terminal, redirected human-readable output, and CSV and JSON as relevant. Run `cargo fmt --check`, `cargo test --locked`, and `cargo clippy --locked --all-targets -- -D warnings` before publishing.
3. Lead the description with what a user sees today and what will change. Use complete sentences and plain English. Avoid first-person phrasing, em dashes, semicolons, and unnecessary stack or supersedes notes. Mention unchanged output modes when relevant. Put the recording below the description, not in place of it.

For example:

> If you save the speed test output to a file or pipe it to another command, the progress bar gets mixed in with the results. The bar now appears only when stderr is connected to a terminal in human-readable mode.

## Record the terminal preview

From the repo root, build the binary and run the bundled recorder with `uv` on macOS or Linux. The script declares its Python dependencies inline and looks for Menlo or DejaVu Sans Mono. On Alpine, install `font-dejavu` if needed. Pass `--font /path/to/monospace.ttf` to use a different font.

```sh
cargo build --locked
uv run .agents/skills/interactive-cli-pr/scripts/record_preview.py \
  --binary ./target/debug/cfspeedtest \
  --output /tmp/cfspeedtest-preview.gif \
  --last-frame /tmp/cfspeedtest-preview-final.png
```

If the checkout being reviewed does not contain this skill yet, use the recorder's absolute path.

- The recorder runs the real binary with stdout and stderr attached to the same pseudo-terminal. Both streams need to be terminals to see the interactive results table. A pipe or `Command::output()` alone captures a different layout.
- A local test server supplies synthetic metadata and payloads. This keeps runs reproducible, avoids public service traffic, and keeps real network details out of the recording. The numbers are for layout review, not a benchmark.
- The fixture paces transfers to 250 Mbit/s down and 100 Mbit/s up by default, so larger samples approach the configured rates. Each download chunk is scheduled by elapsed time. Uploads cannot be paced from the read side, because the kernel buffers megabytes ahead of the client's writes, so the response is held for the transfer time instead. Change the rates with `--down-mbit` and `--up-mbit` if a change is easier to see at a different speed.
- The default demo runs both directions through 100 KB, 1 MB, and 10 MB with the binary's default latency and transfer counts. The recorder sets the max to 10 MB and disables adaptive stopping so all sizes appear. Pacing makes large payloads slow: 10 MB takes about 20 seconds, 25 MB about 50, and 100 MB around 150, which exceeds the CLI's 120-second deadline. The recorder warns if the estimated sweep exceeds the deadline. Use `--max-duration` to give longer runs more time. Use a shorter sweep when it better shows the change, for example `--max-payload-size 100k` for one payload per direction.
- Pass `--parallel N` to record a run with concurrent streams per sample. Each stream is paced independently, so the aggregate numbers in the recording are about `N` times the configured rates. Say so in the caption so the preview is not read as a benchmark.
- The 100 KB row varies by more than the larger rows. A 100 KB transfer spends most of its time on connection setup, so the client's per-request cost is a large share of that row. Do not read it as a fixture problem, and do not try to steady it by slowing the small payloads down.
- Use the clean scenario for general layout changes. Add `--scenario retry` to inject a single HTTP 429 with a two-second wait, or `--scenario partial` for an HTTP 403 after two valid samples. Explain any injected error in the caption so it does not look like a failed demo. PR #313 used the full sweep with the recovered 429 to show the retry line and final diagnostic.
- The recorder applies the real cursor movements with `pyte`, then draws distinct screen states with Pillow and holds on the final frame. It captures text and layout, not terminal colors or font attributes. Use a native terminal recording if the change is about color or styling, or if it needs interactive input. Use `--columns` and `--rows` for a specific viewport and `--start-at 'visible text'` to open on a specific state.
- Open the GIF and, if generated, the final PNG before attaching. Check that viewers can see the change while it is happening, that the final output is legible, and that the recording contains no real IP addresses, secrets, or local paths. If you change defaults or how requests are made, update the fixture or its verification rather than uploading a misleading demo.

## Attach it inline on GitHub

Confirm `gh auth status` succeeds. If it does not, report the issue and stop. Use a version of `gh` that shows `--attach` in `gh pr edit --help`. When the VM's bundled CLI lacked it, PR #313 used a newer official `cli/cli` release in a temporary directory, verified against the published checksum. Do not look for tokens or browser cookies to upload an attachment.

Write the PR body to a temporary Markdown file and include the absolute GIF path exactly as passed to `--attach`:

```markdown
### Terminal preview

Recorded against a local test server. The preview uses the default sample counts and runs every payload size in both directions.

![Terminal recording showing completed payload rows and the live progress bar.](/tmp/cfspeedtest-preview.gif)
```

Create the PR with `gh pr create --draft --title '…' --base master --head BRANCH --body-file BODY --attach /tmp/cfspeedtest-preview.gif` when a draft is requested. For an existing PR, use `gh pr edit NUMBER --body-file BODY --attach /tmp/cfspeedtest-preview.gif`. GitHub replaces the local image path with an inline `user-attachments` URL. Verify the resulting body with `gh pr view NUMBER --json body --jq .body`. Keep generated GIFs and stills out of the git diff. When editing prose only, preserve the existing preview URL.
