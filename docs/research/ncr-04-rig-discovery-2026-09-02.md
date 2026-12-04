# NCR-04 read-only rig discovery — 2026-09-02

This is a sanitized summary of read-only discovery. It is not candidate quality evidence and no
session was launched. Per-run SDP, ICE, metrics, and device evidence belong under the ignored
`artifacts/runtime/` tree.

| Field | aux-infra | NVIDIA validation host |
|---|---|---|
| Actual host | `aux-infra` (`192.0.2.8`) | `gpu-test` (`192.0.2.5`) |
| Quasar revision | `c5594ca6baa7810a564e67bc03d68b1e00656989` | `77d4fd0f00c4cc4199e35ec984de3ab30ac8c625` |
| Protocol revision | `14bc4283af0e7ce15e8089de7353d97a5574c069` | `14bc4283af0e7ce15e8089de7353d97a5574c069` |
| GStreamer | 1.28.4 | 1.28.4 |
| libnice | 0.1.23 | 0.1.23 |
| GPU | AMD Renoir | NVIDIA GeForce RTX 5090 |
| Configured encoder path | Vulkan (`zerocopy=false`) | Vulkan (`zerocopy=true`) |
| Advertised codecs | H.264, H.265 | H.264, H.265, AV1 |
| Microphone instance gate | disabled | enabled |
| Initial video FEC percentage | 0 | 0 |
| ICE servers | present (credentials not read) | present (credentials not read) |
| Input channel contract | reliable and ordered | reliable and ordered |

The server catalog currently contains H.264 constrained-baseline rungs plus H.265 and AV1 rungs.
The live harness must collapse aliases into distinct normalized codec/profile/level/extension
signatures before selecting cells. The effective encoder factory is captured from the live
`session.effective_media` event during NCR-05/NCR-06; the configured `vulkan` value alone is not
accepted as proof of the instantiated factory.

lab-host is not the NVIDIA validation endpoint anymore. Its operator record states that the RTX 5090
was passed through to the `gpu-test` VM; lab-host currently exposes its AMD iGPU. The bake-off therefore
targets `gpu-test` for the NVIDIA encoder family unless the operator moves the device again.

aux-infra is marked infrastructure-only by its current host policy, so it may provide discovery and
impairment infrastructure but must not produce a quality verdict. The production bake-off uses the
current `gpu-test` role and records the resolved physical host in every report instead of assuming
a historical hostname.
