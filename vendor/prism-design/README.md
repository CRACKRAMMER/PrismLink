# PrismDesign 1.1.0

These three unmodified packages come from the [official v1.1.0 GitHub release](https://github.com/CRACKRAMMER/PrismDesign/releases/tag/v1.1.0). The SHA-256 of `prism-design-1.1.0.tar.gz` is `0ed049e7259e9440b2ff814c871efe8921c4851118da96c54716763516621e41`. To verify, download the release's SHA256SUMS and run `sha256sum -c /path/to/SHA256SUMS --ignore-missing` in this directory. The lockfile pins each package's SHA-512 integrity.

The UI imports React controls directly. The Headless and Tokens overrides in package.json (pnpm 9 CI) and pnpm-workspace.yaml (pnpm 12) keep the nested dependencies on the same archive release. Keep both configurations in sync. Add optional extensions only when a product feature uses them. The license and third-party notices are included alongside the packages.
