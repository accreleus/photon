# NCR-17 — impaired-network certification, 2026-09-03

The acceptance criterion this serves is #69's fourth: *"the client survives clean LAN, ordinary
Wi-Fi, impaired Wi-Fi, and VPN profiles, including the provisional 80 ms RTT, ±20 ms jitter,
2 percent loss, and burst-loss floor."* It is the one item of #69 with no evidence behind it.

**One row of eight is measured.** The clean control row ran against lab-host and is reported below
with real numbers. The seven impaired rows **cannot be run on lab-host at all**: its kernel has no
`sch_netem`, so no impairment can be applied. That is in [The blocker](#the-blocker), and it is a
hard fact about the host rather than a scheduling problem.

## The matrix

Seven named conditions, one fixed rung each. Read with `quasar-harness impaired --plan`:

| condition | rtt_ms | jitter_ms | loss % | burst_ms | evidence file |
|---|---|---|---|---|---|
| clean | 0 | 0 | 0.0 | 0 | `clean.json` |
| 1% loss | 0 | 0 | 1.0 | 0 | `loss1.json` |
| 3% loss | 0 | 0 | 3.0 | 0 | `loss3.json` |
| 50 ms RTT | 50 | 0 | 0.0 | 0 | `rtt50.json` |
| 30 ms jitter | 0 | 30 | 0.0 | 0 | `jitter30.json` |
| 2% loss + 40 ms jitter | 0 | 40 | 2.0 | 0 | `loss2-jitter40.json` |
| spec floor 80/20/2% | 80 | 20 | 2.0 | 0 | `combined-floor.json` |
| 2 s blackout | 0 | 0 | 0.0 | 2000 | `blackout2s.json` |

`spec floor 80/20/2%` is #69's own provisional floor — "the provisional 80 ms RTT, ±20 ms jitter,
2 percent loss, and burst-loss floor" — as its own row rather than approximated by
`2% loss + 40 ms jitter`. A matrix that certifies against a nearby combination and reports it as
the floor is answering a question nobody asked.

Named rather than parameterised. A matrix of every knob crossed with every value is a run that
takes a day and answers nothing: the question is not "what does 1.7% loss do", it is "does the
client hold up on a link that is plausibly bad". Each row is one recognisable failure mode, and the
set is small enough to re-run after a change.

Clean runs first, so a rig that is already unhealthy fails the control rather than being blamed on
an impairment. The blackout runs last, because it is the only condition that ends the session.

## What each row records, and why

Loss, latency and jitter do not degrade a stream the same way, and one "it worked" verdict hides
which of them the client is bad at.

| measurement | why it is in the table |
|---|---|
| first frame | a link that works but takes eight seconds to show anything is a different product from one that takes eighty milliseconds |
| present interval p50/p95 | what the user sees; loss shows up here before anywhere else |
| freeze count | the discrete version of the same thing |
| NACK count, packets lost | whether the repair machinery is *doing anything* |
| audio underruns | audio breaks up long before video, and users report it first |
| glass-to-glass p50/p95 | the number the certification is against |
| jitter-buffer held depth | whether the playout controller *moved* |
| CPU copies per presented frame | whether the zero-copy path held under load |
| recovery attempts / recovered | the blackout row's actual subject |

### Two of these are the point rather than the padding

**NACK count under loss.** A stream that survives 3% loss having sent zero NACKs is not resilient;
it is lucky, or the loss never reached it. The reduction reports that as a finding rather than a
clean pass, because a green row there would be the most misleading line in the table.

**Held buffer depth under jitter.** A receive buffer that sits at its start value through 30 ms of
jitter is not adapting, whatever the other numbers say. Adaptation is judged from the *distribution*
(`min != max` over the run) rather than a first/last comparison, so a controller that wandered and
came back is correctly counted as having adapted.

## Verdicts are computed, not asserted

Each row gets one of four verdicts against `Thresholds`, and nothing in the reduction decides a run
"looks fine":

- **Pass** — every measured number inside its threshold.
- **Pass with finding** — held up, but something deserves a person's attention: repair that never
  engaged, a buffer that never moved, the software copy path taken.
- **Fail** — a number over threshold, a degradation that disconnected, a blackout that did not
  recover, or an impairment left uncleared. "Disconnected" is read from the close *code*, not from
  the presence of a `close_observed` event: the harness closes the signaling socket on every
  teardown, so code 1000 arrives on every healthy run, and only an abnormal or application close
  (1006, 4409/4410/4500) means the session was taken away. "Left uncleared" does not apply to the
  clean row, which applies nothing and so has nothing to clear.
- **Inconclusive** — a measurement the verdict depends on is absent.

**Inconclusive is never a pass.** An absent `GlassToGlassMs` series means the sender did not offer
`abs-capture-time`, not that latency was zero, and a certification that could not measure something
has not certified it. `ImpairedReport::certified()` is false if any row is inconclusive, **and it
requires all eight rows to be present**: it counts against `Condition::ALL`, not against the rows it
was handed, because judging only what was collected would let this very run — one row measured,
seven never applied — call itself a certification. The CLI additionally names any condition with no
evidence file as `NOT RUN`, since a summary that lists only what it found reads as though it found
everything.

A row whose impairment never applied is judged inconclusive *before anything else is considered*,
because every number in it describes a link that was never impaired.

## Why the harness does not apply the impairment

`netem` lives on the rig's interface. This process runs on the client. A harness that "applied" an
impairment it never touched would be reporting a link it invented, so the subcommand has two halves
that meet at the evidence file:

```sh
quasar-harness impaired --plan                       # what to apply, per condition
# … apply on the rig with qnetem, run the rung, write <dir>/<condition>.json …
quasar-harness impaired --from-evidence <dir>        # the matrix, with verdicts
```

The `network_applied` and `network_cleared` flags each evidence file already carries are what
connect the two. Neither is taken on trust: unapplied is inconclusive, uncleared is a failure —
loudly, because the next row inherits it and so does the next person on the rig.

## Results

### Clean control row — lab-host, 2026-09-03

`1080p60`, 45 s, headless, supervised harness. Client: MacBook Pro M4 Pro, macOS 26.6. Host: lab-host.

| measurement | value | against threshold |
|---|---|---|
| first frame | **71 ms** | pass (budget 1000 ms) |
| present interval p50 / p95 | **15.1 / 28.2 ms** (n=2663) | pass (p95 budget 50 ms) |
| present interval p99 / max | 105.4 / 968.8 ms | — |
| glass-to-glass | **not measured** | inconclusive — sender offered no `abs-capture-time` |
| freezes | 1 | pass (budget 2) |
| audio underruns | **34** | **FAIL** (budget 20) |
| NACKs sent | 1179 | repair active |
| packets lost | 3 | — |
| CPU copies per presented frame | **0.00** | zero-copy path held |
| playout target | **100 → 150 ms, adapted** | see below |
| playout held depth | 0 ms throughout | see below |
| session ended unexpectedly | no | — |
| impairment applied / cleared | n/a / verified | — |

**Verdict: FAIL — 34 audio underruns, over the budget of 20.**

On a *clean* link. This corroborates the unexplained underrun count in
`ncr-17-lab-host-2026-09-03.md`, which recorded 50 underruns on `1080p60` where every other profile
recorded 5, and noted it was "worth reproducing before it is theorised about". It has now
reproduced, on the same profile, in an independent run. Whether 20 is the right budget is a
separate question from the fact that this profile is an outlier against its own siblings.

> **Amended by #168. This row's FAIL was not a dropout.** Every "audio underrun" figure in this
> document — the 34 here and the 50 it corroborates — is a *queue*-underrun count. The metric was
> wired to the decoded audio queue's `underrun` signal, which fires when that queue momentarily
> empties: the normal steady state of a live stream feeding a clocked sink, and no evidence that
> any audio was lost. A pipeline of that exact shape signals about once a second while rendering
> every sample, which is the rate behind both figures. `AudioUnderruns` now reads the sink's
> rendered position against the pipeline clock; the queue-empty count survives as
> `AudioQueueUnderruns`. The clean control row's verdict should be re-derived from a post-#168
> run before it is read as a defect — and the open question the old number really pointed at is
> whether ~1/s of queue oscillation means the 80 ms audio buffer is too tight at 60 fps.

Two other things this row settles:

- **The two jitter series disagree, and only one of them is the controller.** `jitter_target_ms`
  ran 100 → 150 ms over the run; `jitter_held_ms` read 0 for all 46 samples. The target is what the
  playout controller decides, so that is the series adaptation is judged from, and on this row it
  moved: the verdict is `Adapted`, and **the #161 saturation exemption does not fire.** The
  contingency in the brief — treat the jitter rows as `Inconclusive (controller saturated on clean
  link, #161)` if the control row is pinned at the cap — is therefore not triggered by this
  evidence, and the eventual jitter rows should be judged on their own terms. The held depth of
  zero is a different fact about a different thing: a headless sink drains frames as fast as they
  arrive, so nothing accumulates to hold, whatever the controller asked for. Reading saturation off
  the held depth, as the first version of the summariser did, would have missed the cap entirely on
  exactly the run the exemption was written for. #161 is still the right issue for *why* the target
  climbs to its ceiling on a clean LAN; this row says it climbs rather than sits.
- **Glass-to-glass is unmeasured**, because the sender did not offer `abs-capture-time`. Every row
  in this matrix would be `Inconclusive` on that ground alone until the host offers it, which is
  worth knowing before more rig time is spent.

### The seven impaired rows: not run

Not blocked on scheduling. See below.

## Applying the impairment: `scripts/dev/rig-netem.sh`

There is no `qnetem` skill — the brief that referenced one was working from a stale
`AGENTS.md`, and no such skill exists in this repository, in `~/.claude/skills`, or anywhere in the
workspace. (`quasar-internal` has a `quasar-netem` skill, but it shapes *that* project's rigs
through a helper container and does not apply here.) So impairment is applied directly, over ssh,
by a script in this branch:

```sh
scripts/dev/rig-netem.sh discover              # the client, and the interface that routes to it
scripts/dev/rig-netem.sh apply combined-floor  # shape one condition
scripts/dev/rig-netem.sh status                # tc -s qdisc show, read back
scripts/dev/rig-netem.sh clear                 # unconditional, always safe
```

Everything below describes what is in the file, and only that. An earlier draft of this section
described a port-scoped filter reading the deployment's compose file; that script was never
written, and the one that was scopes by the client's address instead. The description has been
corrected to the code rather than the code left to drift from the description.

Four properties it is built around, each because the obvious version is dangerous:

**It shapes the client's UDP flow, not the interface.** The node agent runs on host networking, so
a flat `netem` on the NIC would also shape the control plane, Postgres, and the SSH session issuing
the commands — launches would start failing for reasons unrelated to the impairment, and the run
would be measuring the harness's own network. `discover` asks the control plane which client
address has a session, and the interface is then resolved from *that* address
(`ip -o route get $client`), so the qdisc and the filter are guaranteed to describe the same host.
A `flower ip_proto udp dst_ip $client` filter puts only that host's media into the shaped band. TCP
is never matched, so the control plane is untouched by construction rather than by port arithmetic.

**The priomap is what keeps SSH alive.** The root is a `prio` qdisc with the netem child on the
band the filter targets (`1:1`, band 0) and an explicit
`priomap 2 2 2 2 2 2 2 2 2 2 2 2 2 2 2 2` — every skb priority to band 2 (`1:3`), which carries no
netem. `prio`'s *default* priomap routes by skb priority, and SSH sets `IPTOS_LOWDELAY`, which
lands in the same band the netem hangs off. Under `blackout2s` that would drop the SSH session
carrying the very commands that clear the blackout, and the trap could not run: the rig would stay
blacked out until someone walked to it. Nothing reaches the shaped band except what the filter
explicitly puts there.

**`clear` is unconditional and there is a trap.** Leaving netem on a shared rig is the worst
outcome available: the next row inherits it, the next person's run is silently wrong, and nothing
in their evidence says so. `clear` deletes the qdisc whether or not the script believes it created
one, `apply` clears before it applies, and a trap on `EXIT INT TERM HUP` clears on any abnormal
exit — INT and HUP as well as EXIT, because a Ctrl-C or a dropped SSH session is exactly when a rig
gets left shaped. The read-back greps for `prio` as well as `netem` and `htb`: a run that died
between installing the root and installing the netem child leaves a `prio` qdisc that greps clean
for "netem" while still being shaping this script put there.

**The flags come from a read-back, not an exit code.** `apply` and `clear` both re-read
`tc -s qdisc show` and fail if the state is not what was asked for. `network_applied` and
`network_cleared` in the evidence are recorded from that read-back, because "the command returned
0" and "the kernel is shaping" are different claims.

Two conditions are not a steady state and the script says so. `blackout2s` holds 100% loss for two
seconds, then clears and reads back on its own: the row measures the *recovery*, and holding total
loss for a whole run would measure a permanently dead link with no recovery to observe.

**The delay figures are the full RTT, not half of it.** Halving would be right for an impairment
applied symmetrically in both directions. This shapes the rig's egress only, so a packet crosses
the impaired path once per round trip and the added delay lands once: `delay 50ms` on egress is a
50 ms RTT increase, not 100 ms. The first version of the script halved them, which would have made
every latency row measure half the condition it claimed.

A unit test (`every_condition_has_a_netem_recipe_in_the_rig_script`) parses the shell script's
`case` arms and compares the delay, jitter and loss it finds against `Condition::profile()` — the
same numbers this document's table reports. Checking only that each condition *had* an arm was not
enough: the arms could say anything, and the halved-RTT bug above passed that check unnoticed.
Rust and shell cannot share a definition, so nothing else stops them drifting, and the failure mode
is either a shell error at 2am on a rig or, worse, a row that quietly measures the wrong link.

## The blocker

**lab-host's kernel cannot do netem.** Not a permissions problem, not a script problem, and not
something a container can work around — a network namespace still needs the qdisc module in the
host kernel.

```
# uname -r  ->  6.18.38-Unraid
# ls /lib/modules/6.18.38-Unraid/kernel/net/sched/
act_bpf  act_gact  act_police  cls_bpf  cls_cgroup  em_ipset
sch_fq_codel  sch_ingress  sch_sfq

# modprobe sch_netem  ->  FATAL: Module sch_netem not found
# modprobe sch_prio   ->  FATAL: Module sch_prio not found
# tc qdisc add dev br0 root handle 1: prio bands 3 priomap 2 2 2 ...
Error: Specified qdisc kind is unknown.
```

`cls_flower` is absent from that list too, so the filter has no more of a kernel to run on than the
qdisc does.

**The corrected script was exercised against this, on 2026-09-03.** `discover` resolved
`br0` / `192.0.2.56` and printed the filter it would install; `apply loss1` cleared first, failed at
the `prio` root with the error above, ran its trap, cleared again, and exited **2** rather than
reporting a shaped link; `clear` then read back `qdisc noqueue 0: root refcnt 2`, and `status`
showed no qdisc and no filters. That exercises the ordering, the trap, the read-back and the
non-zero exit on a real host. What it does **not** exercise is a successful `apply`: with neither
`sch_prio` nor `sch_netem` present, the failure arrives at the first `tc add`, so the priomap, the
`flower` filter, the netem recipes and the blackout's self-clear remain unverified against a
kernel. They are covered only by `shellcheck`, by the `DRY_RUN=1` transcript of the exact commands,
and by the unit test that parses the recipes against `Condition::profile()`.

`sch_fq_codel`, `sch_ingress` and `sch_sfq` are the entire scheduler set. There is no `netem`, no
`prio`, no `htb`, and no `cls_flower` for the filter. All **seven** impaired conditions failed at
`apply` — seven, not six: `clean` applies nothing and is the eighth — and each one cleared
correctly afterwards, with `tc qdisc show dev br0` reading `qdisc noqueue` every time. The trap is
the one part of the script this exercise did demonstrate against a kernel.

The alternatives, and why each is closed:

| option | status |
|---|---|
| netem in a `NET_ADMIN` container on lab-host | closed — a netns needs `sch_netem` in the **host** kernel |
| client-side shaping (`dnctl`/`pfctl` on the Mac) | present, but needs a password this session cannot be given |
| gpu-test | off-limits, 98% disk |
| aux-infra | exists in `rig-dev-login.sh`, but nobody assigned it; not touched |

So the honest position, stated no more strongly than the evidence allows: the apparatus is
complete, and the **unimpaired** path through it is proven on live data — a real session, real
metrics, a real reduction, a real verdict. The **impaired** path is not proven on any host: no
`apply` has ever succeeded, so the shaping half of it has been exercised only in dry run and unit
test. One row is measured; seven are unmeasurable on the assigned host.

### What running the rest will require

**A host whose kernel has `sch_netem`, `sch_prio` and `cls_flower`** — an Unraid build carrying
them, a Linux rig such as aux-infra if it is sanctioned, or client-side dummynet with an operator
present to authorise it. Nothing about the matrix, the script's `tc` invocations or the reduction
needs to change; only the host does. Everything else on this list was already true and remains so:

- One fixed rung for every row. `1080p60-h264` is the natural choice: it is the profile the
  100-cycle gate used, lab-host negotiates it reliably, and holding the rung fixed is what makes the
  rows comparable. Certifying at a *high* rung is a separate question, and mixing the two would
  make every difference ambiguous between "the link" and "the rung".
- Sessions driven through the control-plane API (`scripts/dev/rig-dev-login.sh`), and **every session
  stopped**, including on failure.
- `scripts/dev/rig-netem.sh clear` verified after every row and again at the end — not assumed. The
  uncleared-impairment failure exists in the verdict rules because that is a mistake somebody will
  make.

### The run is headless, and the summariser handles what that costs

**Decided: headless.** This environment has no WindowServer, so a run with a real surface is not
available, and matching the shape of the existing NCR-17 evidence is also what makes these rows
comparable with it.

That has one consequence worth stating exactly once, because it would otherwise produce a defect
report about a defect that does not exist. `ncr-17-lab-host-2026-09-03.md` recorded the playout
controller sitting at its 150 ms cap in five of six runs on a **clean** link, most likely the
submit-cadence fallback a headless run falls back to rather than anything about the link. The
jitter and spec-floor rows exist to test whether the controller adapts — so if it is already
pinned with no impairment applied, those rows would report `Static` for a reason that has nothing
to do with jitter.

So the control row is carried into the later verdicts rather than being remembered by whoever reads
the table. `ControlObservation` records the clean row's playout state — read from `jitter_target_ms`,
the series the controller actually sets, not from `jitter_held_ms`, which on a headless run reads 0
throughout because the sink drains on arrival. When it shows the controller *pinned* at the cap —
static **and** at the ceiling, not merely having reached it while moving — the adaptation verdict
for every row that adds jitter becomes:

> `Inconclusive` — adaptation is unreadable: the clean control row showed the playout controller
> pinned at its 150 ms cap, so a static target under this condition says nothing about the client's
> response to jitter (#161)

"The controller did not respond to jitter" is a defect report about the client. "The controller had
nowhere to go before the impairment was applied" is a fact about the run. Only the first is worth
filing, and reporting the second as the first is how a certification acquires a defect that is not
there. The exemption is narrow: it covers rows that add jitter, so a static buffer under pure loss
is still reported as a finding on its own terms. **#161** carries the underlying question.

**On the row that actually ran, it does not fire.** The clean control row's target moved, 100 →
150 ms, so its verdict is `Adapted` and the exemption stays switched off. The jitter rows, when
they run, will be judged on their own terms.

## Gaps

- **Seven of eight rows are unmeasured**, for the kernel reason above. The matrix does not
  certify — `certified()` requires all eight rows present, so one good row cannot carry a report —
  and each absent row is named `NOT RUN` rather than omitted.
- **Glass-to-glass is unmeasured even on the row that ran.** Until the host offers
  `abs-capture-time`, every row is `Inconclusive` on that ground alone, whatever else it shows.
- **The adaptation column may still come back inconclusive on a later run.** If a clean control
  row shows the controller pinned, every jitter row is `Inconclusive` by construction and the
  matrix does not certify. That is the correct outcome for a headless run, and resolving it needs
  #161, not a looser rule here. It did not happen on this row — the target moved — but a headless
  run is not guaranteed to reproduce that, so the machinery stays.
- **The held depth was zero for the whole run.** Not a controller finding: a headless sink drains
  frames as fast as they arrive, so nothing accumulates. It is recorded alongside the target rather
  than dropped, because a target at the cap with nothing held is a different picture from a full
  buffer, and a table showing only one of the two invites the wrong conclusion.
- **The thresholds are provisional.** `Thresholds::default()` — first frame 1000 ms, g2g p95
  150 ms, present p95 50 ms, 2 freezes, 20 audio underruns — is a floor to argue with, derived from
  #69's own provisional numbers and lab-host's clean-link results. The first real run should move
  them, and they are a struct rather than constants so that is one edit.
- **FEC is not separately observable.** The metric surface has `NackCount` but no ULPFEC recovery
  counter, so the table reports NACK-based repair and infers nothing about FEC. Filed as **#160** —
  it is an engine change, not this branch's. Until it lands, "survived 2% loss" cannot distinguish
  *FEC repaired it*, *NACK retransmission repaired it*, and *the loss never reached the decoder*,
  which are three different products under one green row.
- **Findings that turn out to be engine defects get issues, not fixes here.** If the jitter row
  reports `Static` on a run with a real surface, or the loss rows report zero NACKs, those are
  engine defects and belong in their own issues.

## Verification of what *is* here

- `cargo test -p quasar-harness --lib impaired` — 15 tests, covering: a healthy clean run passes;
  an absent measurement is inconclusive rather than a pass; an unapplied impairment invalidates the
  row before anything else; loss with no NACKs is a finding; a static playout target under jitter is
  a finding; a buffer that wandered and returned counts as adapted; the blackout and the
  degradations are judged by opposite rules; an uncleared impairment fails; every condition applies
  a distinct impairment; one inconclusive row stops the matrix certifying; every condition has a
  matching `netem` recipe in `scripts/dev/rig-netem.sh`; a saturated control row makes the jitter rows
  inconclusive rather than static; the same static reading is still a finding when the control row
  was free to move; the exemption covers only rows that add jitter; and a control row that wandered
  up to the cap is not saturated.
- **The live run found two bugs in the verdict rules that the fixtures had not.** `stopped` was
  being counted as "the session ended", so a healthy run failed the rule that a degradation must
  not disconnect — every harness run emits `stopped` on teardown. And that rule was being applied
  to the clean control row, which applies no impairment to survive. Both fixed; both were only
  visible against a real run.
- lab-host was left clean: `tc qdisc show dev br0` reports `qdisc noqueue`, no filters, and
  `GET /v1/sessions` shows one session in state `stopped` — the baseline run, torn down. No
  session was left live and no impairment was left applied.
- `quasar-harness impaired --plan` prints the table above.
- `quasar-harness impaired --from-evidence` was exercised twice, against two different inputs, and
  they must not be confused with each other. Against a **hand-built healthy fixture** the clean row
  reduces to `PASS`, which is what demonstrates the reduction can produce a pass at all. Against
  the **real evidence recorded on lab-host** (`ncr-17-impaired-clean-lab-host.json`) the clean row
  reduces to `FAIL — 34 audio underruns, over the budget of 20`, which is the result reported in
  the table above. In both cases the absent conditions were named `NOT RUN` and the command exited
  non-zero because the matrix had not certified.
- `scripts/dev/rig-netem.sh` passes `shellcheck`, and `DRY_RUN=1 … apply combined-floor` prints the
  exact `tc` commands it would issue. The dry run also exercised the failure path: the read-back
  check failed and the `EXIT` trap cleared, which is the behaviour that keeps a rig clean.
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` 227 / 143 / 42 / 11 / 8 / 4 pass.
