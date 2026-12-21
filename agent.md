# Mandatory commit and pull request rules

Follow the [NSH contribution guide](https://github.com/longbridge/nsh/blob/main/CONTRIBUTING.md#commits-and-pull-requests)
and [PR template](https://github.com/longbridge/nsh/blob/main/.github/pull_request_template.md)
as adapted below for ohpm-rs. These rules apply to every change, including
documentation, releases and CI.

## Delivery

- Start each independent change on its own topic branch from current
  `main`. One problem, one commit, one PR targeting `main`. Give each
  issue its own PR. Include the necessary tests and documentation in that
  commit. Keep unrelated cleanup and formatting out of the diff.
- Reproduce the problem, trace its cause and review the entire diff.
  Run the relevant tests, formatting checks and Clippy for Rust changes.
  The CI test command is `cargo test --workspace --all-targets --locked --no-fail-fast`.
  For documentation, verify the instructions and links.
- Never push to `main` directly or bypass required checks. Merge only
  through the PR after review and required checks pass.

## Commit subject and PR title

Use the same English `<area>: <Imperative sentence>` for both.

- Pick one lowercase area that best describes the change. Use a crate
  without `ohpm-`, a module or a project area such as `install`,
  `registry`, `cli`, `docs` or `ci`. Conventional prefixes such as
  `fix:`, `feat:` and `chore:` are forbidden.
- Start the sentence with a capitalized imperative verb. Describe the
  effect for users. Aim for 72 characters total, omit the final period
  and leave the PR number to GitHub.
- Example subject — `install: Preserve existing dependencies when adding packages`
- Wrap the English commit body at 72 columns. Explain the problem,
  approach and tradeoffs. Small changes may omit the body.

## PR body

Write in English. Start issue fixes with `Closes #<number>`. Use these
headings in order and omit inapplicable optional sections.

- `## Description` explains the problem, scope and rationale.
- `## Screenshot` shows before and after evidence for visual changes.
- `## Public API` lists every added, changed or removed public item by
  crate or module, including Rust signatures, CLI commands, flags and
  configuration. Give each a one-line purpose. Explain how additions
  fit sibling APIs and cite comparable designs in two or three projects.
- `## Breaking Changes` shows old and new usage in fenced `diff` blocks
  for changes to existing public items, even if old usage still works.
  Preserve released compatibility. Pure additions only need Public API.
- `## Performance` gives comparable before and after measurements for
  hot paths, including the command, timings and relevant counts.
- `## Design record` links or describes the design of changed algorithms,
  protocols or formats. Otherwise state why no design record is needed.
- `## How to Test` provides reproducible commands, results and gaps.
- `## Checklist` records review, tests and applicable compatibility and
  platform checks. Only mark completed checks.
