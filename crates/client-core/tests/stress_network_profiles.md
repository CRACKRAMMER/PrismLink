# Offline video loss and recovery

Run from the repository root with the Rust dependencies already cached. The exact
filters keep the separate Host integration tests out of these media-only runs.

## Short regression

```sh
CARGO_BUILD_JOBS=2 CARGO_NET_OFFLINE=true cargo test --locked -p prismlink-client-core \
  --test stress_network_profiles media_loss_recovery_all_profiles -- --exact --nocapture
```

This test also runs in the normal suite. It processes one 396-frame round each
for LAN Direct, Tailscale P2P and Tailscale DERP.

## Sustained run

```sh
PRISMLINK_MEDIA_SOAK_SECS=60 CARGO_BUILD_JOBS=2 CARGO_NET_OFFLINE=true \
  cargo test --locked -p prismlink-client-core --test stress_network_profiles \
  media_loss_recovery_soak -- --exact --ignored --nocapture
```

The duration is a positive number of wall-clock seconds **per profile**. The
default is 60, so allow at least three minutes plus build time. Each profile
finishes its last round before moving on. Increase the value to 600 for a
30-minute run. Confirm Cargo reports one passing test.

## What the checks cover

The synthetic frames have a 60 fps media clock and run as fast as the CPU allows.
Each profile keeps one receive engine, frame sequence and adaptive bitrate
controller throughout its run. Every 12 frames the controller receives the
observed shard loss and missing frame count. Its FEC decision drives the next
window. The fixture marks the next frame as a keyframe on recovery requests.

| Window | Fault | Expected behavior |
| --- | --- | --- |
| 0 | Drop one data shard | FEC restores the payload without a keyframe request. |
| 1 | Drop a whole frame | The next delta frame signals the gap. A recovery keyframe survives a lost data shard. |
| 2 | Keep only the first shard of five consecutive frames | Eviction requests a keyframe even without a complete frame. FEC restores the next keyframe with one missing shard. |
| 3–32 | Clean delivery | No new recovery requests. Bitrate returns to the initial ceiling and FEC to its baseline. |

Each completed round accounts for six lost frames, three repaired shards and
two receiver-driven recovery keyframes. The frame count includes the injected
losses. Rates in the output are controller targets. This test exercises in-memory
media reassembly and adaptation. Live network throughput, actual codec decoding
and display latency require separate validation.
