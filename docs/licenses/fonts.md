# Bundled fonts (Photon, `shells/photon/resources/fonts`)

Photon's faces (`docs/spec/photon-design-language.md` §1.4, §7.3): Sora for headings, kickers and
titles; Geist Mono, tabular, for every figure; Michroma for the PHOTON wordmark only. Body text is
the platform UI face and is not bundled. All three are under the SIL Open Font License 1.1; the
licence texts are beside this file. `scripts/build/photon-macos-app.sh` stages the font files into
`Photon.app/Contents/Resources/Fonts` and the licence texts into
`Contents/Resources/ThirdPartyLicenses`.

| File | Face | Upstream | Version | sha256 |
|---|---|---|---|---|
| `Sora-Regular.ttf` | Sora 400 | `sora-xor/sora-font`, `fonts/ttf/` at commit `7f9a9c5d0ccd1c099cfac420aa27133df1c5fdc4` (the project publishes no release) | 2.000 | `517e945dedbeeb8d700ccae77d189a6ef2a01f6dcc95ba5d032ef9a30f7f0de9` |
| `Sora-SemiBold.ttf` | Sora 600 | same | 2.000 | `b02621d4009da9a18eb8a5cbe277f084eb9c3f065ba08a6e77769e81863becf2` |
| `GeistMono-Regular.ttf` | Geist Mono 400 | `vercel/geist-font` release `v1.9.2`, `geist-font-v1.9.2.zip` (sha256 `15f066d58dcb99fb10014a49913009fdaf41e464cfb8851a44b44e593c95d3d8`), `GeistMono/ttf/` | 1.9.2 | `686914333e77a620c85b35481064788deb33fc25f69901bdbf296c1bbc26a7fe` |
| `GeistMono-Medium.ttf` | Geist Mono 500 | same | 1.9.2 | `34c0828460d47e697655bc9d730027a4b8baf6e6c9aa46f5f32b653b4797cf36` |
| `GeistMono-SemiBold.ttf` | Geist Mono 600 | same | 1.9.2 | `70b2e3e4218e8bfeed9bf01049411316457936f965e49291863c16f0dafc59a6` |
| `Michroma-Regular.ttf` | Michroma 400 | `googlefonts/Michroma-font`, `fonts/ttf/` at commit `8602c0e9a86c0aa6529cc861926bf727568dcac8` (no release; byte-identical to `google/fonts` `ofl/michroma/` and to the copy in `shells/macos/Resources/Fonts`) | 1.100 | `b62301163788bc5b7f8fcac0b74b184e34e1827e577b499ecb724da065098f87` |

Licence texts: `Sora-OFL.txt`, `GeistMono-OFL.txt`, `Michroma-OFL.txt`.

Only the weights Photon uses are bundled (400 / 500 / 600; no italics). Sora has no static 500;
Sora is used at 600 (headings, kickers) and 400. To update a face, download it from the upstream
above, replace the file, and update its version and sha256 here; `cargo test` (`theme` font
check) fails when a file named in `design/photon.tokens.json` `font-files` is missing.

## Browser build only (`shells/photon-web/assets/fonts`)

A canvas cannot use the platform UI face, so `/play` also ships IBM Plex Sans for body text
(`scripts/web/build-play.sh`), under the SIL Open Font License 1.1. The files were taken from the
GPUI fork, `pierreaubert/sotf-3rdparties` at `233ef4e2dccd42e50ed1d5d63c729cbfe8506722`,
`gpui/assets/fonts/ibm-plex-sans/`, and are byte-identical to IBM's release below.

| File | Face | Upstream | Version | sha256 |
|---|---|---|---|---|
| `IBMPlexSans-Regular.ttf` | IBM Plex Sans 400 | `IBM/plex` release `v6.4.2`, `IBM-Plex-Sans/fonts/complete/ttf/` | 3.005 | `975dcda37d80f038dcd143c22e33ca2d97a0cc5a929aace1c749153b0fe1afa5` |
| `IBMPlexSans-SemiBold.ttf` | IBM Plex Sans 600 | same | 3.005 | `a20caf8286023a6a7a85e40b1d2a4ae9fc3e3b1f9eda8f4c542dd4986af67bb1` |

Licence text: `shells/photon-web/assets/fonts/IBMPlexSans-LICENSE.txt` (sha256
`91c25c350d3cac39da2736d74f7ba37ef648f5237a4e330a240615bc8d8c4360`), shipped as
`IBMPlexSans-OFL.txt`.
