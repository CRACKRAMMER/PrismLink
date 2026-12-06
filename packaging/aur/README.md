# PrismLink Arch Linux & AUR Packaging

## Packages

- `prismlink` (`prismlink-git`): Desktop suite (`prismlink-host`, `prismlink-client`, `prismlink-launcher`), KDE/Wayland `.desktop` restricted interface declarations, user `systemd` service, `uinput` udev rule, and `sysctl` socket buffer tuning.
- `prismlink-relay` (`prismlink-relay-git`): Standalone zero-knowledge rendezvous and encrypted relay server (`prismlink-relay`) + `prismlink-relay.service`.

Both packages are intentionally file-disjoint so `pacman -S prismlink prismlink-relay` installs cleanly without conflicts.

## Local `makepkg` Testing

```bash
# Quick local Arch package build reusing workspace target/release binaries:
python3 scripts/build_local_release.py --targets arch --skip-build

# Test AUR -git PKGBUILD and regenerate .SRCINFO:
cd packaging/aur/prismlink-git
makepkg --printsrcinfo > .SRCINFO
makepkg -s --noconfirm
```

## Pacman Repository

Tagged releases automatically build native `.pkg.tar.zst` packages inside `archlinux:base-devel` via `.github/workflows/arch-repo.yml`, publishing incrementally to `CRACKRAMMER/arch-repo` (`[crackrammer]`) when `ARCH_REPO_TOKEN` is set or falling back to this repository's `gh-pages` (`[prismlink]`).
