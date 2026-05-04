<!--
Thanks for the PR. Please read CONTRIBUTING.md if you haven't.
-->

## What does this PR do?

<!-- One or two sentences. -->

## Why

<!-- The problem this solves or the question it answers. -->

## Checklist

- [ ] `cargo fmt --check` passes
- [ ] `cargo clippy --all-targets --locked -- -D warnings` passes
- [ ] `cargo test --locked` passes
- [ ] `cargo build --release --locked` passes
- [ ] If this changes benchmark output: I have included before / after
      numbers from the same machine in this PR description
- [ ] If this adds a new cache: I have updated `ALL_CACHES` and
      `dispatch()` in `src/main.rs` and the README's caches table

## Benchmark output (if applicable)

<details>
<summary>before</summary>

```
paste the `cargo run --release` table here
```

</details>

<details>
<summary>after</summary>

```
paste the `cargo run --release` table here
```

</details>
