# Homebrew distribution

`Formula/astria.rb` installs the published npm package (`@nodesify/astria`,
prebuilt native binaries, no Rust toolchain) and symlinks the `astria` binary.

## Users install via the tap

```bash
brew install nodesify/tap/astria
```

## Maintaining the tap

Update the existing [tap formula](https://github.com/Nodesify/homebrew-tap/blob/main/Formula/astria.rb)
with the version, URL and SHA-256 printed by the release job. Keep the tap's
installation logic intact. The file here is an example for maintainers.

To recover the three values, run `node scripts/homebrew-formula.mjs` from the
published release tag. It retries the exact version for up to 12 minutes,
downloads the CLI archive and checks its bytes against npm's SHA-512 integrity
value. An empty or unverified download produces no formula values.

Verify the edited formula with `brew install --build-from-source nodesify/tap/astria`
and `astria --version` before publishing the tap change.
