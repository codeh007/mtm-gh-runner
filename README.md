# mtm-gh-runner

Run GitHub Actions jobs on a Linux x86-64 host with Docker, GitHub CLI (`gh`), and glibc 2.35 or later. Authenticate `gh` with a token scoped to the target repository with `Administration: write` permission.

## Start a runner

Start one foreground runner for your repository. Press Ctrl+C to stop.

```sh
export MTM_GH_RUNNER_REPOSITORY=codeh007/gomtm \
export MTM_GH_RUNNER_CONCURRENCY=6 \
&& curl -fsSL https://github.com/codeh007/mtm-gh-runner/releases/latest/download/start.sh | bash
```

The script downloads and verifies the latest launcher. It defaults to group `1`, one slot, and the labels `self-hosted,linux,x64,<repository-name>`. To override these defaults, export `MTM_GH_RUNNER_GROUP_ID`, `MTM_GH_RUNNER_CONCURRENCY`, or `MTM_GH_RUNNER_LABELS` before starting.

`MTM_GH_RUNNER_CPU_POLICY` defaults to `shared`, preserving the previous CPU visibility. Set it to `partition` before startup to divide the CPUs allowed to the launcher evenly among configured runner slots. Each slot's Runner and Docker-in-Docker containers receive the same CPU set. Restart only after active jobs have finished.

You can also [download the Linux x86-64 executable](https://github.com/codeh007/mtm-gh-runner/releases/latest/download/mtm-gh-runner-linux-x86_64) directly. Make it executable with `chmod +x`, set the repository, group and labels, and run it with the `run` argument.

For npm installations, run `npm install --global mtm-gh-runner`, then use the same environment variables and run `mtm-gh-runner run`.

The launcher uses the host `gh` credentials only to request just-in-time runner configuration and remove runner registrations. It does not pass `GH_TOKEN` to jobs. Jobs run in privileged Docker-in-Docker containers, so use this runner only for repositories whose workflows you trust. Job containers do not receive the host Docker socket. Per-slot tool caches persist between jobs.

## Runner image

The launcher pulls the matching image from GHCR and starts it for one job at a time. The image contains the GitHub Actions runner and the toolchain used by gomtm workflows.

## Release

Keep the GHCR package public. If the standalone repository does not inherit write access, grant `codeh007/mtm-gh-runner` the **Write** role under [Manage Actions access](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility#ensuring-workflow-access-to-your-package).

Push one `vX.Y.Z` tag at a time. The tag must match the Cargo and npm versions. The [publish workflow](.github/workflows/publish.yml) verifies the public image and publishes the launcher, its license notices, and the matching startup script. The npm package uses the same executable.

Set the `NPM_TOKEN` Actions secret to an unexpired [npm granular access token](https://docs.npmjs.com/creating-and-viewing-access-tokens/) with publish permission for `mtm-gh-runner` and **Bypass 2FA** enabled. Rotate it before expiry.

To publish the already-built `v0.3.5` package, run the publish workflow manually from `main` while the original release artifact is available. This does not rebuild or push its image. Use tags for subsequent releases.

## Development

Requires Rust 1.90+, Node.js, and Docker. Install Cargo About with its CLI feature before building:

```sh
cargo install cargo-about --locked --features cli
```

Then run:

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets --no-deps -- -D warnings
npm run build
npm pack --dry-run
npm run image
```
