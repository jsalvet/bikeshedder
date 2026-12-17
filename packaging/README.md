# Releasing

Set the new `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and merge to `main`.
Then tag that commit.

```sh
git tag v0.2.0 && git push origin v0.2.0
```

The [release workflow](../.github/workflows/release.yml) checks the tag, runs the tests on Linux,
Windows and macOS, then publishes in this order:

1. The crate on crates.io, which can't be undone.
2. A GitHub release with macOS, Linux and Windows binaries and generated notes.
   `https://bikeshedder.app/install.ps1` installs from it: it finds the Windows zip by its name in
   `SHA256SUMS`.
3. The formula in [jsalvet/homebrew-tap](https://github.com/jsalvet/homebrew-tap), made from
   [the template here](homebrew/bikeshedder.rb).

If a step fails, fix its cause and choose **Re-run failed jobs**. To try the build without publishing,
start the workflow by hand from the Actions tab.

## One-time setup

1. Make this repository public, as Homebrew downloads the binaries from its releases.
2. Publish the first version by hand, because crates.io accepts a workflow only for an existing crate:
   `cargo login`, then `cargo publish --locked`.
3. In the crate's settings on crates.io, under **Trusted Publishing**, add GitHub with owner `jsalvet`,
   repository `bikeshedder`, workflow `release.yml` and no environment.
4. Create the public repository `jsalvet/homebrew-tap` with an initial commit. Give it a deploy key
   with write access, and save the private key here as the secret `HOMEBREW_TAP_DEPLOY_KEY`.
5. Push the tag for that first version. The workflow sees that the crate is already published and does
   the rest.
