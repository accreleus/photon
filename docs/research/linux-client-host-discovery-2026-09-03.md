# Linux Photon client (NCR-08) — build/test host discovery

Read-only survey, 2026-09-03. All commands run non-interactively over existing SSH aliases; nothing installed or changed on any host.

## Host comparison

| | **gpu-test** (gpu-test role) | **aux-infra** (aux-infra role) | **lab-host** (hypervisor/appliance) |
|---|---|---|---|
| OS | Fedora Linux 44 (Server) | Ubuntu 26.04.1 LTS "Resolute Raccoon" | Unraid OS 7.3.2 |
| Kernel | 7.1.7-200.fc44.x86_64 | 7.0.0-30-generic | 6.18.38-Unraid |
| CPU / RAM | 8 vCPU / 31 GiB (26 GiB avail) | 6 vCPU / 6.7 GiB (4.3 GiB avail) | AMD 9950X3D 16-core (20 threads visible) / 91 GiB (33 GiB avail) |
| Disk free (/) | 198G total, 45G avail (78% used) | 217G total, 75G avail (64% used) | rootfs 46G, 44G avail (docker/appdata live elsewhere per hosts.json — array-backed) |
| GPU | NVIDIA RTX 5090 (passthrough), driver 610.57.04, CUDA UMD 13.3 — nvidia-smi works | AMD Renoir iGPU (Radeon Vega, RDNA/GFX9) via `lspci`; no vainfo/vulkaninfo binary on host to query further | AMD 9950X3D iGPU (Raphael, VCN 3.1.2) at `/dev/dri/renderD129` (world-writable perms, `card1`/`renderD129`); NVIDIA no longer visible here (`nvidia-smi`: "No supported GPUs" — expected, card is passed to gpu-test) |
| vainfo/vulkaninfo (host) | not installed | not installed | not installed |
| Display session | `loginctl`: 5 sessions, all `XDG_SESSION_TYPE=tty`; user in `video`/`render` via `wheel`,`docker` groups | 4 sessions, all `tty` | N/A (appliance, no user session) |
| Wayland compositor installed (host) | none (`sway`/`weston`/`cage`/`gnome-shell` all absent) | none | none checked (not a dev host) |
| GPU render node access | `/dev/dri/renderD128` world group `render` (rw-rw-rw- effectively via group), user `quasar` in no `render`/`video` group listed explicitly but `docker` group lets containers use `--device` | `/dev/dri/renderD128`, group `video`/`render`; user `aux-infra` **not** in `render`/`video` group (only adm,sudo,dip,plugdev,users,lxd,docker,ollama) — likely needs `--group-add` or root for direct access | `/dev/dri/renderD129` perms `crwxrwxrwx` (world rwx) — accessible to any container mounting it |
| Rust toolchain (host) | none (`cargo`/`rustc`/`rustup` not found) | none | not checked (appliance) |
| GStreamer (host) | not installed | not installed | not checked |
| GTK4 dev headers (host) | not found via pkg-config | pkg-config itself not installed | not checked |
| libnice (host) | not found | pkg-config missing | not checked |
| Docker | 29.7.2, working; images include `quasar-agent-dev:latest`/`quasar-dev:latest` (13.7GB, Fedora 43 container base), `quasar-node-agent:latest`, steam/control-plane images | 29.7.2, working; images include `quasar-devtools:local`, `quasar-node-agent:latest`, `quasar-app:dev`, `quasar-netem:latest` — **no agent-dev/build image with a Rust toolchain observed** | 29.5.3, working; many `quasar-nv:*`, `quasar-dev:*` (9.86GB), `quasar-steam:*`, `quasar-diagnostics-app` images present |

## `quasar-agent-dev:latest` image (pulled/inspected on gpu-test) — candidate build container

- Base: Fedora Linux 43 (Container Image).
- Rust: `cargo 1.94.0`, `rustc 1.94.0` — present and current.
- GStreamer: `1.28.4`, plus the Quasar-forked `gst-wayland-display` compositor source built in (a `gstwaylanddisplaysrc` element responded with a CUDA-load-failure log line, i.e. it's registered and runs plugin init).
- GStreamer element probe (`gst-inspect-1.0 <name>`):
  - **FOUND**: `webrtcbin`, `nvcodec` (NVIDIA codec plugin, implies `nvh264dec`/`nvh264enc` family available), `glimagesink`, `vulkandevice`
  - **missing**: `vaapih264dec`, `vah264dec` (expected — this is the NVIDIA box, no VA-API stack), `nvh264dec` (as a standalone factory name — likely registered under a different factory name inside the `nvcodec` plugin; the plugin itself is present), `gtk4paintablesink`, `waylandsink`, `vulkanupload`
- `weston-14.0.2-2.fc43.x86_64` **is installed** (rpm confirms) — a headless Wayland compositor is already present in this image.
- `libnice-0.1.22` and `libnice-devel` **are installed**.
- `gtk4`/`gtk4-devel` **not installed** in the image (`rpm -q` confirms absent). `sway`/`cage` also absent.
- This image is Quasar's node-agent build environment, not a GTK client build environment — it has the right Rust/GStreamer/compositor bones but needs GTK4 dev packages layered on (via `dnf install gtk4-devel` inside a derived image/container — not on any host directly) before a GTK4 Photon shell could build there.

## `hosts.json` operator notes relevant here

- gpu-test is the sanctioned "primary validation host since 2026-08-12" — a Fedora VM on lab-host with the RTX 5090 passed through; lab-host's own `nvidia-smi` correctly shows no GPU (expected, not a fault).
- gpu-test's NVIDIA userspace comes from a Quasar-provisioned driver **volume** (`deploy_quasar-nvidia-driver`), not a host install — ad-hoc containers need that volume mounted at `/opt/quasar/nvidia-driver` plus `__EGL_VENDOR_LIBRARY_DIRS`, `__EGL_EXTERNAL_PLATFORM_CONFIG_DIRS`, `GBM_BACKENDS_PATH` env vars pointed into it (recipe lives in the gst-wayland-display `ci/harness.sh` header) — this matters for any headless-compositor / EGL test on gpu-test.
- gpu-test root filesystem is shared with docker and currently 78% full (45G free) — check `df` and prune the builder cache before large builds.
- **aux-infra is infra-only by standing operator directive (2026-07-31): "Building or quality-testing Quasar itself here is banned."** The task brief says build/smoke is fine, but this conflicts with the documented policy — flagging for the user rather than treating aux-infra as a build host. aux-infra exists to run netem/IFB impairment shaping and the headless browser peer for tests aimed at gpu-test.
- aux-infra's LAN NIC is WiFi — even a "clean" baseline carries jitter; root filesystem has been known to run 100% full — check `df` first.
- lab-host: "NOT A NORMAL DEV HOST" per the task brief and confirmed by hosts.json — it's a hypervisor/appliance box. Two GPUs of note: the RTX 5090 is passed to gpu-test (not usable on lab-host itself), and the 9950X3D iGPU (Raphael, VCN 3.1.2) at `/dev/dri/renderD129` does both VA and Vulkan h264/h265 encode and was "live-validated 2026-08-28." Blackwell (5090) requires NVIDIA *open* kernel modules on lab-host's hypervisor layer — operator-side fix only (Unraid plugin + reboot), not agent-actionable.
- lab-host working-dir rule (operator directive): any file staged on lab-host goes under `dir` (`/mnt/user/appdata/quasar`) only — never `/tmp`.
- lab-host's `/root/.ssh` is on ramdisk and does not survive reboot (re-provision with `qhost reauth`); its ssh alias needs `IdentityAgent=none` or the connection hangs ~60s (confirmed — the working command used in this survey already does this).
- lab-host's `runtime_image` (`quasar-node-agent:latest`) is explicitly **not** a Rust build environment — the agent binary is baked in; ad-hoc cargo work should use `quasar-agent-dev`/`quasar-dev` images instead, which do exist on lab-host (`quasar-dev:20260803-1341` etc.).

## Existing Linux client / GTK / Wayland reference work in the Quasar repo

- No GTK4 or "Linux client" work exists in the Quasar repo — Quasar is server/control-plane/node-agent only, no client code.
- The relevant reusable asset is **`gst-wayland-display`** (Quasar's fork, `github.com/salty2011/gst-wayland-display`, pinned per `docs/third-party-pins.md`, currently on `develop` = upstream `43d4c25` + 10 Quasar commits). It's a **compositor** (nested/headless Wayland compositor that exposes a GStreamer src pad for encode), not a client-side consumer — it runs on the encode/host side, not the playback side. Its patches live at `deploy/patches/vulkan/*.patch` (mostly historical record now — see `deploy/patches/vulkan/README.md`; the `gst-wayland-display-*` patches are applied as real commits on the fork's `develop` branch since 2026-07-26, not patch-applied at build time).
- No `weston`/`cage`/`sway` reference docs in Quasar's own `docs/`, but `weston` ships inside `quasar-agent-dev`'s Fedora 43 base (likely a `gst-wayland-display`/GStreamer test dependency, not client-shell related) — still useful as a known-good headless-Wayland binary already validated to run in that environment.
- `deploy/Dockerfile.vulkan` is the from-source GStreamer 1.28.4 + gst-wayland-display build recipe an agent build container for the GTK4 client's playback/decode side could reference for GStreamer version/patch parity (same GStreamer version the server encodes with), though the client needs *decode* elements (`nvh264dec`/`vah264dec`/`vaapih264dec`) rather than the encode-side `vulkanh264enc`/`vulkanh265enc` this Dockerfile builds.

## Recommendation

**Use gpu-test as the primary Linux build/test host for Photon's Linux client.** It is the only candidate with a working GPU (NVIDIA RTX 5090, driver confirmed functional via `nvidia-smi`), the most headroom (31GB RAM, 8 vCPU), and the sanctioned "primary validation host" role in `hosts.json`. lab-host is explicitly ruled out as a dev host by the task brief and by its own hosts.json ("NOT A NORMAL DEV HOST", ramdisk SSH, working-dir/tmp restriction) — treat it as encode-side infra only, not somewhere to build/run a GTK4 client. aux-infra is documented as infra-only by a **standing operator directive that directly conflicts with the task brief's "fine for build/smoke" framing** — this should be confirmed with the user/operator before using aux-infra for anything beyond what qnetem/impairment work already sanctions; do not build or run Photon there without an explicit exception.

**Build container plan for gpu-test:** none of the three hosts has GTK4, GStreamer, libnice, or a Rust toolchain installed at the OS level. gpu-test's `quasar-agent-dev:latest` image is the closest thing to a ready-made build container — Rust 1.94, GStreamer 1.28.4 with the gst-wayland-display fork built in, libnice-devel present, and `weston` already installed — but it is missing `gtk4-devel` and would need that layered on in a derived image (an agent could propose a Dockerfile change / derived image; actually building and pushing a new image on the rig is an install-equivalent action and should go through the operator or a scoped, explicitly-approved build step, not be done ad hoc on the rig by an agent per this task's read-only constraint).

**Headless-compositor plan for unattended runs:** run the GTK4 shell inside a nested/headless Wayland session using `weston --backend=headless` (already present in the dev image) or `cage` (would need installing) as the compositor, pointed at gpu-test's `/dev/dri/renderD128` render node for GPU-accelerated GTK4 rendering + hardware decode, inside a container that mounts that device node plus the NVIDIA driver volume (`deploy_quasar-nvidia-driver`) with the EGL/GBM env vars documented in the gst-wayland-display `ci/harness.sh` header. This avoids needing a real logged-in Wayland session (none exists on any host — all `loginctl` sessions report `XDG_SESSION_TYPE=tty`) and keeps the whole build+run loop scriptable over the existing headless SSH aliases.

**Operator vs agent split:**
- *Operator-only*: installing `gtk4-devel`/GTK4 runtime packages on the host OS (task brief prohibits agent package installs on rigs); building/publishing a new `quasar-agent-dev`-derived image with GTK4 baked in, if that's the chosen path; resolving the aux-infra infra-only-vs-build-smoke policy conflict; any lab-host kernel-module/driver change.
- *Agent-may-do (read-only/scoped)*: drafting the Dockerfile/derived-image changes for review; running `cargo build`/`cargo test` and `weston --backend=headless` + smoke runs inside an already-approved container on gpu-test once GTK4 deps exist there; gst-inspect/vainfo/vulkaninfo probes; log collection.

## Caveats / things this survey could not verify

- vainfo/vulkaninfo were not installed on any host's OS, so VA-API/Vulkan capability could only be confirmed indirectly (via `nvidia-smi` on gpu-test, `lspci` on aux-infra, device-node presence on lab-host) — a real capability check needs those tools inside a container or installed by the operator.
- aux-infra's GPU (AMD Renoir, RDNA/GFX9 discrete-mobile-class iGPU) is markedly weaker than gpu-test's RTX 5090 or lab-host's 9950X3D iGPU (VCN 3.1.2) — even if the policy conflict is resolved in favor of using it for smoke tests, it's a lower-fidelity decode target and has the least free RAM (4.3GB avail) of the three.
- Did not check whether `quasar-agent-dev` on lab-host or aux-infra' `quasar-devtools:local` image contains a usable Rust+GStreamer+GTK4 base — only gpu-test's copy was inspected in depth, since gpu-test is the recommended host.
