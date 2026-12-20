# PrismLink Relay for Linux

Extract the archive for the machine that will run the relay. Use the x64 archive on AMD64 and the arm64 archive on AArch64. Both TCP and UDP use port 48995 by default.

## Container

Run these commands from the extracted directory. It includes a prebuilt executable, so the image build only needs the Debian base image. For offline builds, load `debian:bookworm-slim` for the target architecture into the local Docker image store first. The container runs as UID and GID 65532.

```sh
docker build -t prismlink-relay .
docker run --rm prismlink-relay --help
```

For a private relay, set `PRISMLINK_RELAY_KEY` in your environment and configure the same key on your hosts and clients. The following command requires the variable to be set and passes it by name.

```sh
: "${PRISMLINK_RELAY_KEY:?Set PRISMLINK_RELAY_KEY first}"
docker run --rm -e PRISMLINK_RELAY_KEY -p 48995:48995/tcp -p 48995:48995/udp prismlink-relay
```

## Native Linux and systemd

Run `./prismlink-relay --help` for command-line options. To use the included unit on a system without a packaged copy, install the binary at `/usr/bin/prismlink-relay` and the unit at `/etc/systemd/system/prismlink-relay.service`. For a private relay, put `PRISMLINK_RELAY_KEY=…` with your own key in a root-only `/etc/prismlink-relay.env` before starting the unit. Reload systemd and enable the service with `systemctl daemon-reload` and `systemctl enable --now prismlink-relay.service`.
