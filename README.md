# mtm-gh-runner

Run GitHub Actions jobs on a Linux x86-64 host with Docker, GitHub CLI (`gh`), and glibc 2.35 or later. Authenticate `gh` with a token scoped to the target repository with `Administration: write` permission.

## Start a runner

Copy this block to start one foreground runner for `codeh007/gomtm`. It uses `curl`, `sha256sum`, and `tar` to install the prebuilt launcher. Press Ctrl+C to stop.

```sh
sh -eu <<'SH'
version=0.3.5
directory="${XDG_DATA_HOME:-$HOME/.local/share}/mtm-gh-runner/$version"
mkdir -p "$directory"
cd "$directory"
base="https://github.com/codeh007/mtm-gh-runner/releases/download/v$version"
archive="mtm-gh-runner-$version.tgz"
curl -fsSLO "$base/$archive"
curl -fsSLO "$base/SHA256SUMS"
sha256sum --check SHA256SUMS
tar -xzf "$archive" package/dist/mtm-gh-runner package/dist/THIRD_PARTY_LICENSES.json
export MTM_GH_RUNNER_REPOSITORY=codeh007/gomtm
export MTM_GH_RUNNER_LABELS=self-hosted,linux,x64,gomtm
export MTM_GH_RUNNER_GROUP_ID=1
export MTM_GH_RUNNER_CONCURRENCY=1
exec ./package/dist/mtm-gh-runner run
SH
```

For another repository, change the repository name, runner group ID, and labels to match its workflows. Set `MTM_GH_RUNNER_CONCURRENCY` to the number of slots you want, or omit it to size the runner from host CPU and memory.

For npm installations, run `npm install --global mtm-gh-runner`, then use the same environment variables and run `mtm-gh-runner run`.

The launcher uses the host `gh` credentials only to request just-in-time runner configuration and remove runner registrations. It does not pass `GH_TOKEN` to jobs. Jobs run in privileged Docker-in-Docker containers, so use this runner only for repositories whose workflows you trust. Job containers do not receive the host Docker socket. Per-slot tool caches persist between jobs.

## Runner image

The image contains the GitHub Actions runner and the toolchain used by gomtm workflows. The launcher starts it for one job at a time.

```sh
docker pull ghcr.io/codeh007/mtm-gh-runner:0.3.5
```

Image tags match the Cargo and npm versions. Keep published tags available for callers pinned to an older version. Build locally with `npm run image`.

## Release

Keep the GHCR package public. If the standalone repository does not inherit write access, grant `codeh007/mtm-gh-runner` the **Write** role under [Manage Actions access](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility#ensuring-workflow-access-to-your-package).

Push one `vX.Y.Z` tag at a time. The tag must match the Cargo and npm versions. The [publish workflow](.github/workflows/publish.yml) verifies the public amd64 image against the tagged commit, then attaches the tested launcher archive and `SHA256SUMS` to the GitHub Release. The npm package uses the same archive.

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
