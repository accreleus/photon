// The browser media engine's page half (#23): WebRTC and the signaling socket, which only the
// page's thread can hold (RTCPeerConnection is not available in workers).
//
// Core's player runs on a worker; its media candidate (`src/media.rs`) hands commands to this
// module through `globalThis.photonMedia` and gets events back through the module's
// `photon_media_event` export. Every rule (when to restart ICE, what a close code means, when the
// stream is revealed) is core's: this file only performs the protocol (`protocol/signaling.md`:
// the host offers, the client answers, trickle ICE both ways, `pc` "video" or "audio") and reports
// what happened.

// @PLAYOUT@ and @PRESENT_DEDUP@ are filled in by scripts/web/build-play.sh with hashed URLs.
import {
  PlayoutController,
  PRESENT_MIN_SAMPLES,
  applyPlayout,
  median,
  playoutOverride,
  resolveInitialPlayoutMs,
  stddev,
} from "@PLAYOUT@";
import {
  INITIAL_FRAME_DEDUP_STATE,
  INITIAL_PRESENT_FRAME_METADATA_STATE,
  feedPresentedFrame,
  feedPresentedFrames,
  presentedDisplayMs,
  presentedFrameKey,
} from "@PRESENT_DEDUP@";

/** @type {(json: string) => void} */
let emitToCore = () => {};
let session = null;
/** The module's exports (`install`), for the WebTransport path's calls into core's machine. */
let moduleExports = null;
/** The WebTransport path (`wt.js`), loaded the first time a session is planned onto it.
 *  @WT@ is filled in by scripts/web/build-play.sh. */
const WT = "@WT@";
/** Where the picture is placed (`place`), for whichever element shows it. */
let placed = { visible: false, x: 0, y: 0, width: 0, height: 0 };
/** Game input holds the pointer: a press while it is not locked asks again (a gesture now). */
let wantLock = false;
/** The Keyboard Lock on Escape, held while game input has the pointer and the page is in full
 *  screen (`syncKeyboardLock`). */
let keyboardLock = null;
/** The page itself asked to leave full screen (`toggleFullscreen`: the HUD's button, the launch's
 *  own full screen at the session's end), and the browser has not answered yet. */
let exitAsked = false;

/** Hold the Keyboard Lock exactly while game input is captured and the page is in full screen,
 *  as the classic client does: Escape then goes to the game, and a long press is the browser's
 *  way out. Called on every pointer-lock and full-screen change. */
function syncKeyboardLock() {
  keyboardLock ??= keyboardLocker(() => globalThis.navigator?.keyboard);
  keyboardLock.sync(wantLock && globalThis.document?.fullscreenElement != null);
}

/** Report one event to core: `[generation, kind, ...fields]`. */
function emit(gen, kind, ...fields) {
  try {
    emitToCore(JSON.stringify([gen, kind, ...fields]));
  } catch (error) {
    console.error("photon-web: a media event was not delivered", error);
  }
}

function videoElement() {
  return /** @type {HTMLVideoElement} */ (document.getElementById("play-video"));
}

function audioElement() {
  let audio = /** @type {HTMLAudioElement | null} */ (document.getElementById("play-audio"));
  if (!audio) {
    audio = document.createElement("audio");
    audio.id = "play-audio";
    audio.autoplay = true;
    document.body.appendChild(audio);
  }
  return audio;
}

/** Start playback, and again on the next user gesture if the browser refused it (autoplay). */
function play(element) {
  const attempt = element.play();
  if (attempt && attempt.catch) {
    attempt.catch(() => {
      const retry = () => {
        element.play().catch(() => {});
      };
      addEventListener("pointerdown", retry, { once: true, capture: true });
      addEventListener("keydown", retry, { once: true, capture: true });
    });
  }
}

/** How long a `restart_ice` waits for its offer before another may be sent: core's own ICE restart
 *  timeout (`RecoveryConfig::ice_restart_timeout`). */
const RESTART_WAIT_MS = 8000;

class Session {
  constructor({ gen, url, iceServers, offers, playout0Ms }) {
    this.gen = gen;
    this.iceServers = iceServers ?? [];
    const search = globalThis.location?.search ?? "";
    this.playoutOverrideMs = playoutOverride(search);
    this.initialPlayoutMs = resolveInitialPlayoutMs(playout0Ms, search);
    this.playout = null;
    this.presentMetadataState = INITIAL_PRESENT_FRAME_METADATA_STATE;
    this.frameDedupState = INITIAL_FRAME_DEDUP_STATE;
    this.presentMedianMs = null;
    this.presentIntervals = [];
    this.playoutFreezes = 0;
    this.playoutSpanMs = 0;
    // A hidden tab presents nothing: drop both presentation clocks immediately on hide (matching
    // React telemetry.ts:405-411, #552) so the first frame after returning reseeds instead of
    // turning the hidden gap into one long interval.
    this.onVisibilityChange = () => {
      if (globalThis.document?.visibilityState !== "visible") {
        this.resetPresentFrameState();
      }
    };
    globalThis.document?.addEventListener?.("visibilitychange", this.onVisibilityChange);
    this.pcs = { video: null, audio: null };
    this.offerEpoch = { video: 0, audio: 0 };
    this.inbound = { video: Promise.resolve(), audio: Promise.resolve() };
    this.interrupted = { video: false, audio: false };
    this.failed = { video: false, audio: false };
    this.connFailed = { video: false, audio: false };
    // One `restart_ice` per peer connection at a time (accreleus/quasar#1774), per socket: while
    // one waits for its offer, a further request is not sent; the offer that comes answers it.
    this.restarts = { video: null, audio: null };
    // Requests made while the socket is not open: sent when it opens.
    this.pendingRestart = { video: false, audio: false };
    this.channel = null;
    this.closed = false;
    this.audioHeld = false;
    this.firstFrame = false;
    this.watching = false;
    this.frameCallbackId = null;
    this.onLoadedData = null;
    this.ticker = null;
    this.last = null;
    this.stats = setInterval(() => this.sample(), 500);
    this.up = { video: false, audio: false };
    // The video peer has connected at least once on this attach: kept across a rebuild (unlike
    // `up`), so a failure after it is a mid-session one that the ladder mends, never a launch's.
    this.played = false;
    // Input-channel replies received on this attach (part of the media count).
    this.pongs = 0;
    this.presented = 0;
    // Counts peer-connection sets: work queued for one set never touches the next.
    this.peerSet = 0;
    this.connect(url, offers, false, false);
  }

  /** Drop both presentation clocks so the next callback seeds instead of spanning a hidden or
   *  restarted gap (matching React telemetry.ts resetPresentFrameState, #552). */
  resetPresentFrameState() {
    this.presentMetadataState = INITIAL_PRESENT_FRAME_METADATA_STATE;
    this.frameDedupState = INITIAL_FRAME_DEDUP_STATE;
  }

  /** Current receiver playout target (ms), reported to telemetry as `playout_target_ms`. */
  playoutTargetMs() {
    return this.playout ? this.playout.currentMs() : this.initialPlayoutMs;
  }

  /** The video receiver's figures since the last look, for core's stream health and the HUD. */
  async sample() {
    const peer = this.pcs.video;
    if (!peer || this.closed) return;
    const set = this.peerSet;
    let inbound = null;
    let reports = 0;
    let pairRtt = null;
    try {
      (await peer.getStats()).forEach((report) => {
        if (report.type === "inbound-rtp" && report.kind === "video") inbound = report;
        if (report.type === "remote-outbound-rtp") reports += report.reportsSent ?? 0;
        if (report.type === "candidate-pair" && report.nominated && report.state === "succeeded"
            && typeof report.currentRoundTripTime === "number") {
          pairRtt = report.currentRoundTripTime * 1000;
        }
      });
    } catch {
      return;
    }
    // A rebuild during the await retired this peer: its counters are not the new peer's, and as
    // the baseline they would give the replacement's first sample a negative bitrate.
    if (this.closed || set !== this.peerSet) return;
    // Everything the video peer receives, for core's media-silence watch (amendment 110): RTP,
    // the host's RTCP sender reports (they keep coming on a static screen) and input replies.
    // Only a path that carries nothing stops all three.
    const media = (inbound?.packetsReceived ?? 0) + reports + this.pongs;
    // Watched: on screen, and the stream has shown a picture (a launch still waiting for its
    // first frame is the loader's, not a stall).
    const hidden = globalThis.document?.visibilityState === "hidden";
    const watched = !hidden && this.presented > 0;
    emit(this.gen, "media", media, watched);
    // A host that answers no input ping: the transport's own round trip stands in for it.
    if (pairRtt !== null && !(performance.now() - (this.lastPong ?? -Infinity) < 3000)) {
      emit(this.gen, "rtt", pairRtt);
    }
    if (!inbound) return;
    const quality = videoElement()?.getVideoPlaybackQuality?.() ?? null;
    const now = {
      presented: this.presented,
      at: inbound.timestamp,
      frames: inbound.framesDecoded ?? 0,
      received: typeof inbound.framesReceived === "number" ? inbound.framesReceived : null,
      dropped: typeof inbound.framesDropped === "number" ? inbound.framesDropped : null,
      playbackTotal: typeof quality?.totalVideoFrames === "number" ? quality.totalVideoFrames : null,
      playbackDropped: typeof quality?.droppedVideoFrames === "number" ? quality.droppedVideoFrames : null,
      bytes: inbound.bytesReceived ?? 0,
      decode: inbound.totalDecodeTime ?? 0,
      lost: inbound.packetsLost ?? 0,
      freezes: typeof inbound.freezeCount === "number" ? inbound.freezeCount : null,
    };
    const last = this.last;
    this.last = now;
    if (!last || now.at <= last.at) return;
    const seconds = (now.at - last.at) / 1000;
    const delta = (cur, prev) =>
      typeof cur === "number" && typeof prev === "number" ? Math.max(0, cur - prev) : null;
    const frames = Math.max(0, now.frames - last.frames);
    const presented = Math.max(0, now.presented - last.presented);
    const freezeDelta = delta(now.freezes, last.freezes) ?? 0;
    this.playoutFreezes += freezeDelta;
    this.playoutSpanMs += seconds * 1000;
    // Feed the AS-05 playout controller at ~1 Hz (matching React's telemetry cadence) so each
    // 5 s evaluation window holds ~5 one-second sigma samples.
    if (this.playoutSpanMs >= 950) {
      const intervals = this.presentIntervals;
      this.presentIntervals = [];
      const freezeCount = this.playoutFreezes;
      this.playoutFreezes = 0;
      this.playoutSpanMs = 0;
      // Matching React telemetry.ts drainPresentWindow (#552): reset callback-cadence dedup state
      // per drain, but keep presentMetadataState across drains so a real stall spanning the
      // boundary still reads as one long interval.
      this.frameDedupState = INITIAL_FRAME_DEDUP_STATE;
      const med = intervals.length >= PRESENT_MIN_SAMPLES ? median(intervals) : null;
      this.presentMedianMs = med != null && med > 0 ? med : null;
      const sdMs = this.presentMedianMs != null ? stddev(intervals) : null;
      this.playout?.sample({ sdMs, freezeCount });
    }
    emit(this.gen, "stats", {
      seconds,
      frames,
      decoded: frames,
      presented,
      presentedRatio: frames > 0 ? presented / frames : null,
      framesReceived: delta(now.received, last.received),
      framesDropped: delta(now.dropped, last.dropped),
      playbackTotalFrames: delta(now.playbackTotal, last.playbackTotal),
      playbackDroppedFrames: delta(now.playbackDropped, last.playbackDropped),
      intervalMs: presented > 0 ? (seconds * 1000) / presented : null,
      kbps: ((now.bytes - last.bytes) * 8) / 1000 / seconds,
      decodeMs: frames > 0 ? ((now.decode - last.decode) * 1000) / frames : null,
      lost: Math.max(0, now.lost - last.lost),
      playoutTargetMs: this.playoutTargetMs(),
    });
  }

  /** Open the signaling socket. `offers`: the peers to ask for an offer once it is open
   *  (`restart_ice`); `reattaching`: a replacement socket; `rebuild`: peer connections were
   *  recreated for this attach (`ReattachMode::Rebuild`). */
  connect(url, offers, reattaching, rebuild = false) {
    const ws = new WebSocket(url);
    this.ws = ws;
    // A request on the old socket is gone with it: the new one starts with no request waiting.
    this.restartDone("video");
    this.restartDone("audio");
    ws.onopen = () => {
      if (ws !== this.ws || this.closed) return;
      const ask = {
        video: !!offers?.video || this.pendingRestart.video || !!rebuild,
        audio: !!offers?.audio || this.pendingRestart.audio || !!rebuild,
      };
      // Only an in-place re-attach that kept the video peer uninterrupted reports `reattached`
      // (core's `Reattached` assumes video never stopped). Anything that re-offers video resets
      // the first-frame latch so the recovered video re-emits `frame` (`FirstFrame`).
      const videoKept = reattaching && !ask.video && !this.interrupted.video && !rebuild;
      if (reattaching && !videoKept) {
        this.firstFrame = false;
      }
      emit(this.gen, "opened");
      if (videoKept) {
        emit(this.gen, "reattached");
      }
      this.pendingRestart = { video: false, audio: false };
      if (ask.video) this.restartIce("video");
      if (ask.audio) this.restartIce("audio");
    };
    ws.onclose = (event) => {
      if (ws !== this.ws || this.closed) return;
      emit(this.gen, "close", event.code);
    };
    ws.onmessage = (event) => {
      if (ws !== this.ws || this.closed) return;
      let message;
      try {
        message = JSON.parse(event.data);
      } catch {
        return;
      }
      const pc = message.pc === "audio" ? "audio" : "video";
      if (message.type === "offer" && typeof message.sdp === "string") {
        const epoch = ++this.offerEpoch[pc];
        // The request this offer answers, if one was waiting on this socket.
        const restart = this.restarts[pc];
        emit(this.gen, "sdp", pc, "host_offer", message.sdp);
        const set = this.peerSet;
        this.inOrder(pc, () => this.answer(pc, message.sdp, epoch, restart, set, ws));
      } else if (message.type === "ice" && message.candidate) {
        const candidate = message.candidate;
        const set = this.peerSet;
        this.inOrder(pc, async () => {
          // A candidate for a peer set a rebuild has since replaced is not the new set's.
          if (set !== this.peerSet) return;
          try {
            await this.peer(pc).addIceCandidate(candidate);
          } catch {
            // A trickle candidate that does not apply is not fatal.
          }
        });
      } else if (message.type === "error") {
        // The host refused or failed: a waiting request gets nothing more; core decides again.
        this.restartDone(pc);
        emit(this.gen, "error", pc, message.code ?? null, String(message.message ?? ""));
      } else if (message.type === "bye") {
        emit(this.gen, "bye");
      }
    };
  }

  /** Send on the current socket; false when it is not open (the message is dropped). */
  send(message) {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return false;
    this.ws.send(JSON.stringify(message));
    return true;
  }

  /** Run `job` after everything already queued for `pc`: offers and candidates in order. */
  inOrder(pc, job) {
    this.inbound[pc] = this.inbound[pc].then(async () => {
      if (!this.closed) await job();
    });
  }

  /** Answer `pc`'s offer from socket `ws`. The answer is for that socket only: the host that
   *  made the offer is behind it. */
  async answer(pc, sdp, epoch, restart, set = this.peerSet, ws = this.ws) {
    const superseded = () =>
      set !== this.peerSet || epoch !== this.offerEpoch[pc] || this.closed;
    // Queued behind other work, an offer can come due after a rebuild: it never reaches the
    // rebuilt peer. A newer offer for the same peer does not stop this one being applied: a
    // candidate queued between the two needs a remote description to apply to.
    if (set !== this.peerSet || this.closed) return;
    try {
      const peer = this.peer(pc);
      await peer.setRemoteDescription({ type: "offer", sdp });
      if (superseded()) return;
      const answer = await peer.createAnswer();
      if (superseded()) return;
      await peer.setLocalDescription(answer);
      if (superseded()) return;
      // An in-place re-attach replaced the socket while the answer was being made, and no new
      // offer came (peer set and epoch unchanged). The new socket never sent this offer, so the
      // answer is not its to carry. But the host may still be waiting on it (the relay does not
      // replay a delivered offer), so the peer asks the new socket for a fresh offer, the way a
      // re-attach asks for one on open, and answers that (#125 review). A request already
      // waiting there brings the offer anyway; one made before the socket opens goes out then.
      if (ws !== this.ws) {
        if (!this.restarts[pc]) this.restartIce(pc);
        return;
      }
      const sent = this.send({ type: "answer", pc, sdp: answer.sdp });
      if (sent) {
        this.restartDone(pc, restart);
      } else {
        // The socket closed after the offer came but before core replaced it, so its identity
        // still matches and the answer is simply lost. The host still waits on one, and a
        // signaling-only re-attach would ask for no offer: the peer needs one on the next socket,
        // asked for on open together with any request already pending there (#127).
        this.pendingRestart[pc] = true;
      }
      emit(this.gen, "sdp", pc, "client_answer", answer.sdp);
    } catch (error) {
      if (superseded()) return;
      this.restartDone(pc, restart);
      if (pc === "audio") {
        emit(this.gen, "audio-failed", `audio negotiation failed: ${error}`);
      } else if (this.played) {
        // Mid-session (a restart's or a rebuild's offer): the ladder rebuilds the peer
        // connections; a peer that cannot be negotiated is never a reason to end the session.
        console.warn(`photon-web: ${pc} negotiation failed mid-session: ${error}`);
        this.iceFailed(pc);
      } else {
        emit(this.gen, "failed", "pipeline", `${pc} negotiation failed: ${error}`);
      }
    }
  }

  /** `pc`'s peer is dead: tell core once per failure (re-armed when it connects again). */
  iceFailed(pc) {
    this.interrupted[pc] = true;
    if (!this.failed[pc]) {
      this.failed[pc] = true;
      emit(this.gen, "ice-failed", pc);
    }
  }

  /** The peer connection for `pc`; the audio one is made on its first offer or candidate. */
  peer(pc) {
    if (this.pcs[pc]) return this.pcs[pc];
    const peer = new RTCPeerConnection({ iceServers: this.iceServers });
    this.pcs[pc] = peer;
    peer.onicecandidate = (event) => {
      if (this.pcs[pc] !== peer || this.closed || !event.candidate) return;
      this.send({
        type: "ice",
        pc,
        candidate: {
          candidate: event.candidate.candidate,
          sdpMid: event.candidate.sdpMid,
          sdpMLineIndex: event.candidate.sdpMLineIndex,
        },
      });
      emit(this.gen, "trickle", pc);
    };
    peer.oniceconnectionstatechange = () => {
      if (this.pcs[pc] !== peer || this.closed) return;
      const state = peer.iceConnectionState;
      if (state === "connected" || state === "completed") {
        this.failed[pc] = false;
        if (this.interrupted[pc]) {
          this.interrupted[pc] = false;
          emit(this.gen, "recovered", pc);
        } else if (!this.up[pc]) {
          // Once: `completed` follows `connected` in some browsers.
          this.up[pc] = true;
          if (pc === "video") this.played = true;
          emit(this.gen, "connected", pc);
        }
      } else if (state === "disconnected") {
        if (!this.interrupted[pc]) {
          this.interrupted[pc] = true;
          emit(this.gen, "interrupted", pc);
        }
      } else if (state === "failed") {
        // Distinct from `disconnected` (#65): a browser reports `failed` once ICE is dead, and
        // the host never restarts ICE, so report it even if `disconnected` already fired.
        this.iceFailed(pc);
      }
    };
    peer.onconnectionstatechange = () => {
      if (this.pcs[pc] !== peer || this.closed) return;
      // Connected again (also after a DTLS-only failure, which ICE states never show): re-arm.
      if (peer.connectionState === "connected") {
        this.failed[pc] = false;
        this.connFailed[pc] = false;
      }
      if (peer.connectionState !== "failed" || peer.iceConnectionState === "failed") return;
      if (pc === "audio") {
        // Non-fatal: core retries the audio peer and keeps video playing.
        emit(this.gen, "audio-failed", "audio: the peer connection failed");
        return;
      }
      // A failed video peer is never a reason to end the session. Chrome reports the aggregate
      // `failed` while iceConnectionState still says `disconnected` once ICE consent is lost.
      // Amendment 110 does not take that as the host's ICE failing: it is an early `failed` that
      // keeps the restart_ice path, and core's media-silence watch rebuilds the peer connections
      // once no media has arrived for its bound. ICE's own `failed` still rebuilds at once.
      if (!this.connFailed[pc]) {
        this.connFailed[pc] = true;
        this.interrupted[pc] = true;
        emit(this.gen, "conn-failed", pc);
      }
    };
    peer.ontrack = (event) => {
      if (this.pcs[pc] !== peer || this.closed) return;
      const stream = event.streams[0] ?? new MediaStream([event.track]);
      if (pc === "video" && event.track.kind === "video") {
        this.playout?.stop();
        this.playout = null;
        if (event.receiver) {
          if (this.playoutOverrideMs != null) {
            // `?playout=` pins the buffer and keeps the adaptive controller off.
            applyPlayout(event.receiver, this.initialPlayoutMs);
          } else {
            this.playout = new PlayoutController({
              receiver: event.receiver,
              playout0Ms: this.initialPlayoutMs,
            });
            this.playout.start();
          }
        }
        const video = videoElement();
        video.muted = true;
        video.srcObject = stream;
        play(video);
        this.watchFrames(video);
        emit(this.gen, "track", "video");
      } else if (event.track.kind === "audio") {
        const audio = audioElement();
        audio.srcObject = stream;
        audio.muted = this.audioHeld;
        play(audio);
        emit(this.gen, "track", "audio");
      }
    };
    if (pc === "video") {
      peer.ondatachannel = (event) => {
        if (this.pcs[pc] !== peer || this.closed) return;
        if (event.channel.label !== "input") return;
        const channel = event.channel;
        channel.onopen = () => {
          if (this.channel !== channel) return;
          emit(this.gen, "channel", channel.ordered, channel.maxRetransmits === null);
          // The input round trip, for the HUD's latency (`protocol/input.md` ping/pong).
          clearInterval(this.pinger);
          let id = 0;
          this.pings = new Map();
          this.pinger = setInterval(() => {
            if (channel.readyState === "open") {
              const tc = performance.now();
              this.pings.set(++id, tc);
              if (this.pings.size > 16) this.pings.delete(this.pings.keys().next().value);
              channel.send(JSON.stringify({ t: "ping", id, tc }));
            }
          }, 1000);
        };
        channel.onmessage = (message) => {
          let reply;
          try {
            const text = typeof message.data === "string"
              ? message.data
              : new TextDecoder().decode(message.data);
            reply = JSON.parse(text);
          } catch {
            return;
          }
          if (reply?.t === "pong") {
            // The host need not echo `tc`: the id finds when it was sent.
            const sent = this.pings?.get(reply.id) ?? (typeof reply.tc === "number" ? reply.tc : null);
            this.pings?.delete(reply.id);
            if (sent !== null) {
              this.lastPong = performance.now();
              this.pongs += 1;
              emit(this.gen, "rtt", this.lastPong - sent);
            }
          } else if (reply?.t === "ping") {
            // The host may ping too: answer with our clock.
            channel.send(JSON.stringify({ t: "pong", id: reply.id, tc: reply.tc, ts: performance.now() }));
          }
        };
        this.channel = channel;
        if (channel.readyState === "open") channel.onopen();
      };
    }
    return peer;
  }

  /** The first presented frame, and every one after it (`presented`, for the frame interval
   *  the HUD shows), from the video element. */
  watchFrames(video) {
    if (this.watching) return;
    this.watching = true;
    // A restarted loop cannot continue the previous run's display clock (React telemetry.ts #552).
    this.resetPresentFrameState();
    const seen = () => {
      if (this.firstFrame || this.closed) return;
      this.firstFrame = true;
      emit(this.gen, "frame");
    };
    if ("requestVideoFrameCallback" in video) {
      const each = (_now, metadata) => {
        if (this.closed || !this.watching) return;
        // The next callback is asked for whatever the bookkeeping does: one throw must not end
        // the frame loop for the rest of the session.
        try {
          seen();
          this.presented += 1;
          // Feed the playout sigma window exactly as React telemetry.ts:980-1018 does.
          const now = performance.now();
          const presented = metadata?.presentedFrames;
          const displayMs = presentedDisplayMs(metadata);
          if (typeof presented === "number" && Number.isFinite(presented) && displayMs != null) {
            const { intervalsMs, nextState } = feedPresentedFrames(
              this.presentMetadataState,
              presented,
              displayMs,
              this.presentMedianMs,
            );
            this.presentMetadataState = nextState;
            this.presentIntervals.push(...intervalsMs);
          } else {
            const { intervalMs, nextState } = feedPresentedFrame(
              this.frameDedupState,
              presentedFrameKey(metadata),
              now,
            );
            this.frameDedupState = nextState;
            if (intervalMs != null) {
              this.presentIntervals.push(intervalMs);
            }
          }
        } finally {
          this.frameCallbackId = video.requestVideoFrameCallback(each);
        }
      };
      this.frameCallbackId = video.requestVideoFrameCallback(each);
    } else {
      const onLoaded = () => seen();
      this.onLoadedData = onLoaded;
      video.addEventListener?.("loadeddata", onLoaded);
      // No per-frame callback: count the picture moving on, so a swap's proof is not vacuous.
      let last = -1;
      const tick = () => {
        if (this.closed || !this.watching) return clearInterval(this.ticker);
        if (video.currentTime !== last) {
          last = video.currentTime;
          seen();
          this.presented += 1;
        }
      };
      this.ticker = setInterval(tick, 16);
    }
  }

  stopWatchingFrames(video) {
    this.watching = false;
    this.resetPresentFrameState();
    if (this.frameCallbackId != null) {
      video?.cancelVideoFrameCallback?.(this.frameCallbackId);
      this.frameCallbackId = null;
    }
    if (this.ticker != null) {
      clearInterval(this.ticker);
      this.ticker = null;
    }
    if (this.onLoadedData) {
      video?.removeEventListener?.("loadeddata", this.onLoadedData);
      this.onLoadedData = null;
    }
  }

  /** Tear down the current peer connections so a rebuild starts on fresh ones. */
  closePeers() {
    this.playout?.stop();
    this.playout = null;
    this.presentMedianMs = null;
    this.presentIntervals = [];
    this.playoutFreezes = 0;
    this.playoutSpanMs = 0;
    clearInterval(this.pinger);
    this.pinger = null;
    this.pings = null;
    this.channel = null;
    this.offerEpoch.video += 1;
    this.offerEpoch.audio += 1;
    this.peerSet += 1;
    this.inbound = { video: Promise.resolve(), audio: Promise.resolve() };
    this.up = { video: false, audio: false };
    this.interrupted = { video: false, audio: false };
    this.failed = { video: false, audio: false };
    this.connFailed = { video: false, audio: false };
    this.pongs = 0;
    this.last = null;
    this.firstFrame = false;
    for (const pc of ["video", "audio"]) {
      const peer = this.pcs[pc];
      this.pcs[pc] = null;
      if (!peer) continue;
      peer.onicecandidate = null;
      peer.oniceconnectionstatechange = null;
      peer.onconnectionstatechange = null;
      peer.ontrack = null;
      peer.ondatachannel = null;
      try {
        peer.close();
      } catch {
        // Already closed.
      }
    }
    const video = videoElement();
    this.stopWatchingFrames(video);
    if (video) video.srcObject = null;
    const audio = document.getElementById("play-audio");
    if (audio) audio.srcObject = null;
  }

  /** Ask the host for a fresh offer on `pc`. While a request on this socket still waits for its
   *  offer (answered, refused, or `RESTART_WAIT_MS` passed), this one rides on it, and is sent
   *  again only if that wait runs out with no offer. A request while the socket is not open goes
   *  when it opens. */
  restartIce(pc) {
    if (this.closed) return;
    const waiting = this.restarts[pc];
    if (waiting) {
      waiting.again = true;
      return;
    }
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      this.pendingRestart[pc] = true;
      return;
    }
    const restart = { again: false, timer: 0 };
    restart.timer = setTimeout(() => {
      if (this.restarts[pc] !== restart) return;
      this.restarts[pc] = null;
      if (restart.again) this.restartIce(pc);
    }, RESTART_WAIT_MS);
    this.restarts[pc] = restart;
    this.send({ type: "restart_ice", pc });
  }

  /** The wait on `pc` is over (its offer answered, refused, or a new socket). With `restart`,
   *  only if that is still the request waiting: an offer from before it does not end it. */
  restartDone(pc, restart) {
    const waiting = this.restarts[pc];
    if (!waiting || (restart !== undefined && restart !== waiting)) return;
    clearTimeout(waiting.timer);
    this.restarts[pc] = null;
  }

  /** Core's swap continuity check (MED-24): two more presented frames within 3 s and no new
   *  offer is "continuous"; anything else is a diagnostic. Core ends the swap on either. */
  watchSwap() {
    clearInterval(this.swapWatch);
    const frames = this.presented;
    const offers = this.offerEpoch.video + this.offerEpoch.audio;
    const started = performance.now();
    this.swapWatch = setInterval(() => {
      if (this.closed) return clearInterval(this.swapWatch);
      const renegotiated = this.offerEpoch.video + this.offerEpoch.audio - offers;
      const seen = this.presented - frames;
      let verdict = null;
      if (renegotiated > 0) {
        verdict = ["renegotiated", `renegotiated: ${renegotiated} offer(s) crossed the swap window`];
      } else if (seen >= 2) {
        verdict = ["continuous", ""];
      } else if (performance.now() - started >= 3000) {
        verdict = ["unproven", `presented ${seen} frame(s) in 3000 ms; continuity unproven`];
      }
      if (!verdict) return;
      clearInterval(this.swapWatch);
      emit(this.gen, "swap", ...verdict);
    }, 50);
  }

  reattach({ url, offers, iceServers, rebuild = false }) {
    if (Array.isArray(iceServers)) {
      this.iceServers = iceServers;
      if (!rebuild) {
        for (const peer of Object.values(this.pcs)) {
          try {
            peer?.setConfiguration?.({ iceServers: this.iceServers });
          } catch {
            // Older browsers or closed peers ignore live ICE server updates.
          }
        }
      }
    }
    if (rebuild) {
      this.closePeers();
    }
    const old = this.ws;
    this.connect(url, offers, true, !!rebuild);
    try {
      old?.close(1000);
    } catch {
      // Already closed.
    }
  }

  input(text) {
    if (this.channel && this.channel.readyState === "open") this.channel.send(text);
  }

  holdAudio(held) {
    this.audioHeld = held;
    const audio = document.getElementById("play-audio");
    if (audio) audio.muted = held;
  }

  stop() {
    this.closed = true;
    globalThis.document?.removeEventListener?.("visibilitychange", this.onVisibilityChange);
    this.restartDone("video");
    this.restartDone("audio");
    clearInterval(this.swapWatch);
    clearInterval(this.stats);
    try {
      this.ws?.close(1000);
    } catch {
      // Already closed.
    }
    this.closePeers();
  }
}

/** A session planned onto WebTransport (`wt.js`), and the WebRTC it falls back to: the same
 *  attach, so the session's signaling is ready (`control-api.md` §Transport fallback). */
class WebTransportSession {
  constructor(attach) {
    this.gen = attach.gen;
    this.attach = attach;
    this.wt = null;
    this.stopped = false;
    this.heldAudio = false;
    /** After a fallback whose signaling token was too old: waiting for core's `Reattach`. */
    this.awaitingSignaling = false;
    import(WT).then(
      (module) => {
        if (this.stopped) return;
        this.wt = new module.WtSession({
          gen: this.gen,
          wt: attach.wt,
          glue: moduleExports,
          emit: (kind, ...fields) => emit(this.gen, kind, ...fields),
          fallBack: (needsSignaling) => this.fallBack(needsSignaling),
        });
        this.wt.holdAudio(this.heldAudio);
        place();
      },
      (error) => {
        if (this.stopped) return;
        emit(this.gen, "wt-fallback", "internal", `the WebTransport path did not load: ${error}`, false);
        this.fallBack(false);
      },
    );
  }

  /** WebTransport is closed and reported: the session's WebRTC, now or once core has minted
   *  fresh signaling (`reattach`). */
  fallBack(needsSignaling) {
    if (this.stopped || session !== this) return;
    this.wt = null;
    if (needsSignaling) {
      this.awaitingSignaling = true;
      place();
      return;
    }
    session = new Session({ ...this.attach, wt: undefined });
    place();
  }

  reattach({ url, offers, iceServers }) {
    if (!this.awaitingSignaling || session !== this) return;
    session = new Session({
      ...this.attach,
      wt: undefined,
      url,
      offers,
      iceServers: Array.isArray(iceServers) ? iceServers : this.attach.iceServers,
    });
    place();
  }

  restartIce() {}

  input(text) {
    this.wt?.input(text);
  }

  holdAudio(held) {
    this.heldAudio = held;
    this.wt?.holdAudio(held);
  }

  watchSwap() {
    // An app swap keeps the session's transport; WebTransport's own reconfiguration (a new
    // hello_ack) carries it, and its frames keep coming: continuous unless they stop.
    const before = this.wt?.media.counters().presented ?? 0;
    setTimeout(() => {
      if (this.stopped || session !== this) return;
      const after = this.wt?.media.counters().presented ?? 0;
      if (after - before >= 2) emit(this.gen, "swap", "continuous");
      else emit(this.gen, "swap", "frames", "no frames for 3 s after the swap");
    }, 3000);
  }

  stop() {
    this.stopped = true;
    this.wt?.stop();
    this.wt = null;
  }
}

const media = {
  attach(json) {
    session?.stop();
    const attach = JSON.parse(json);
    console.info(`photon-web: media attach ${attach.gen}${attach.wt ? " (WebTransport)" : ""}`);
    session = attach.wt ? new WebTransportSession(attach) : new Session(attach);
    place();
  },
  reattach(json) {
    const { gen, url, offers, iceServers, rebuild } = JSON.parse(json);
    if (session && session.gen === gen) {
      session.reattach({ url, offers, iceServers, rebuild });
    }
  },
  restartIce(gen, pc) {
    if (session && session.gen === gen) session.restartIce(pc);
  },
  input(gen, text) {
    if (session && session.gen === gen) session.input(text);
  },
  holdAudio(gen, held) {
    if (session && session.gen === gen) session.holdAudio(held);
  },
  watchSwap(gen) {
    if (session && session.gen === gen) session.watchSwap();
  },
  stop(gen) {
    console.info(`photon-web: media stop ${gen}`);
    if (session && session.gen === gen) {
      session.stop();
      session = null;
    }
  },
  /** Where the picture goes, in CSS pixels; `visible` false hides it. */
  place(visible, x, y, width, height) {
    placed = { visible, x, y, width, height };
    place();
  },
  /** The pointer lock game input asks for (on the canvas the picture is under). A request
   *  outside a user gesture is refused by the browser; the next press asks again. */
  lockPointer() {
    wantLock = true;
    syncKeyboardLock();
    const canvas = document.querySelector("body > canvas:not(#play-wt)");
    if (!canvas || document.pointerLockElement === canvas) return;
    try {
      const request = canvas.requestPointerLock({ unadjustedMovement: true });
      request?.catch?.(() => canvas.requestPointerLock()?.catch?.(() => {}));
    } catch {
      try {
        canvas.requestPointerLock();
      } catch {
        // No pointer lock: input still flows as absolute positions.
      }
    }
  },
  unlockPointer() {
    wantLock = false;
    syncKeyboardLock();
    if (document.pointerLockElement) document.exitPointerLock();
  },
  pointerLocked() {
    return document.pointerLockElement != null;
  },
  /** Enter or leave full screen for the whole page, so the `<video>` under the canvas shows in it
   *  (the canvas alone would leave the picture out). Asked from the session view right after the
   *  person's click or key, inside the browser's user-activation window; a refusal is logged. The
   *  view follows `fullscreenchange`, Esc included. Returns "enter", "exit" or "none". */
  toggleFullscreen() {
    exitAsked = globalThis.document?.fullscreenElement != null;
    return toggleFullscreen(globalThis.document, () => { exitAsked = false; });
  },
  /** The connected pads, for core's router (`src/input.rs`), as JSON. */
  gamepads() {
    let pads = [];
    try {
      pads = globalThis.navigator?.getGamepads?.() ?? [];
    } catch {
      pads = [];
    }
    return JSON.stringify(gamepadReport(pads));
  },
};

/** `document`'s full screen, toggled on its root element. `onRefused` hears a refusal, now
 *  or when the browser's promise settles. */
export function toggleFullscreen(doc, onRefused = () => {}) {
  if (!doc) return "none";
  const refused = (error) => {
    console.warn("photon-web: full screen was refused:", String(error?.message ?? error));
    onRefused();
  };
  if (doc.fullscreenElement) {
    try {
      doc.exitFullscreen?.()?.catch?.(refused);
    } catch (error) {
      refused(error);
    }
    return "exit";
  }
  const root = doc.documentElement;
  if (!root?.requestFullscreen) return "none";
  try {
    root.requestFullscreen({ navigationUI: "hide" })?.catch?.(refused);
  } catch (error) {
    refused(error);
    return "none";
  }
  return "enter";
}

/**
 * The Keyboard Lock on Escape (`navigator.keyboard`, Chromium only), following one wish: held or
 * not. `keyboard()` gives the API or nothing; a browser without it keeps today's behaviour and
 * nothing is thrown. A lock that settles after the wish has moved on is released again (the race
 * a quick full-screen exit makes), and a refusal is warned about once.
 * `sync` returns "unsupported", "locking", "held", "released" or "free".
 */
export function keyboardLocker(keyboard, warn = (...args) => console.warn(...args)) {
  let wanted = false;
  let warned = false;
  let latest = 0;
  const refused = (error) => {
    wanted = false;
    if (warned) return;
    warned = true;
    warn("photon-web: the browser refused the keyboard lock; Escape leaves full screen:",
      String(error?.message ?? error));
  };
  return {
    sync(want) {
      const api = keyboard();
      if (typeof api?.lock !== "function" || typeof api?.unlock !== "function") return "unsupported";
      want = Boolean(want);
      if (want === wanted) return want ? "held" : "free";
      wanted = want;
      if (!want) {
        try {
          api.unlock();
        } catch {
          // Nothing held.
        }
        return "released";
      }
      // Each lock request is told apart: a request that a later one replaced may still settle,
      // in either order, and only the newest request's refusal is a refusal.
      const request = ++latest;
      let asked;
      try {
        asked = api.lock(["Escape"]);
      } catch (error) {
        refused(error);
        return "unsupported";
      }
      Promise.resolve(asked).then(
        () => {
          if (wanted) return;
          try {
            api.unlock();
          } catch {
            // Already released.
          }
        },
        (error) => {
          // An unlock while the lock was pending aborts it, and a replaced request may be
          // rejected after its successor started: neither is a refusal.
          if (request === latest && wanted) refused(error);
        },
      );
      return "locking";
    },
  };
}

/** Controllers with no standard layout, already named in the console (once each). */
const unmappedPads = new Set();

/**
 * The Gamepad API's pads as core reads them: connected pads, each `{ index, id, buttons, axes }`
 * with button values `0..1`, which core reads in the W3C standard order. A pad whose `mapping` is
 * not "standard" is forwarded as it is, as the classic client does, and named once per pad id:
 * its buttons and sticks may be in the wrong places.
 */
export function gamepadReport(pads) {
  const report = [];
  for (const pad of Array.from(pads ?? [])) {
    if (!pad || pad.connected === false) continue;
    const id = String(pad.id ?? "");
    if (pad.mapping !== "standard" && !unmappedPads.has(id)) {
      unmappedPads.add(id);
      console.warn(
        "photon-web: a controller with no standard layout is read in standard order; its buttons and sticks may be wrong:",
        id);
    }
    report.push({
      index: pad.index,
      id,
      buttons: Array.from(pad.buttons ?? [], (button) =>
        typeof button === "number" ? button : Number(button?.value ?? (button?.pressed ? 1 : 0)) || 0),
      axes: Array.from(pad.axes ?? [], (axis) => Number(axis) || 0),
    });
  }
  return report;
}

/** Called by the bootstrap with the module's exports, before the module starts. */
/** Show the picture where the session view laid it out (`placed`): the `<video>` for WebRTC, the
 *  WebTransport path's canvas (`wt.js`) for WebTransport; the other hidden. */
function place() {
  const { visible, x, y, width, height } = placed;
  const onWebTransport = session instanceof WebTransportSession;
  const video = videoElement();
  const canvas = document.getElementById("play-wt");
  // Between a fallback and its fresh signaling neither has a picture.
  const shown = onWebTransport ? (session.awaitingSignaling ? null : canvas) : video;
  for (const element of [video, canvas]) {
    if (element && element !== shown) element.style.display = "none";
  }
  if (!shown) return;
  shown.style.display = visible ? "block" : "none";
  if (!visible) return;
  Object.assign(shown.style, {
    inset: "auto",
    left: `${x}px`,
    top: `${y}px`,
    width: `${width}px`,
    height: `${height}px`,
  });
}

export function install(glue) {
  moduleExports = glue;
  emitToCore = (json) => glue.photon_media_event(json);
  globalThis.photonMedia = media;
}

/** Called once the module has started: perform what the player's worker queued, every 4 ms. */
export function start(glue) {
  installInput(glue);
  setInterval(() => {
    try {
      glue.photon_media_pump();
    } catch (error) {
      console.error("photon-web: the media pump failed", error);
    }
  }, 4);
}

// --- game input ------------------------------------------------------------------------------
// The page's keyboard, mouse and wheel, handed to core's router (`src/input.rs`) ahead of the
// canvas. What the router keeps for the game is stopped here, so GPUI never sees it.

/** `KeyboardEvent.code` → Linux evdev keycode (`input-event-codes.h`). */
const EVDEV = (() => {
  const table = {
    Escape: 1, Minus: 12, Equal: 13, Backspace: 14, Tab: 15, BracketLeft: 26, BracketRight: 27,
    Enter: 28, ControlLeft: 29, Semicolon: 39, Quote: 40, Backquote: 41, ShiftLeft: 42,
    Backslash: 43, Comma: 51, Period: 52, Slash: 53, ShiftRight: 54, NumpadMultiply: 55,
    AltLeft: 56, Space: 57, CapsLock: 58, NumLock: 69, ScrollLock: 70, Numpad7: 71, Numpad8: 72,
    Numpad9: 73, NumpadSubtract: 74, Numpad4: 75, Numpad5: 76, Numpad6: 77, NumpadAdd: 78,
    Numpad1: 79, Numpad2: 80, Numpad3: 81, Numpad0: 82, NumpadDecimal: 83, IntlBackslash: 86,
    F11: 87, F12: 88, NumpadEnter: 96, ControlRight: 97, NumpadDivide: 98, PrintScreen: 99,
    AltRight: 100, Home: 102, ArrowUp: 103, PageUp: 104, ArrowLeft: 105, ArrowRight: 106,
    End: 107, ArrowDown: 108, PageDown: 109, Insert: 110, Delete: 111, Pause: 119,
    MetaLeft: 125, MetaRight: 126, ContextMenu: 127,
  };
  "QWERTYUIOP".split("").forEach((k, i) => { table[`Key${k}`] = 16 + i; });
  "ASDFGHJKL".split("").forEach((k, i) => { table[`Key${k}`] = 30 + i; });
  "ZXCVBNM".split("").forEach((k, i) => { table[`Key${k}`] = 44 + i; });
  "1234567890".split("").forEach((k, i) => { table[`Digit${k}`] = 2 + i; });
  for (let i = 1; i <= 10; i++) table[`F${i}`] = 58 + i;
  return table;
})();

/** `MouseEvent.button` → Linux `BTN_*`. */
const BUTTONS = { 0: 0x110, 1: 0x112, 2: 0x111, 3: 0x113, 4: 0x114 };

function installInput(glue) {
  const send = (kind, a = 0, b = 0, c = 0) => {
    try {
      return glue.photon_input(kind, a, b, c);
    } catch {
      return false;
    }
  };
  const keep = (event, taken) => {
    if (!taken) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  // Keys the game was given and not yet released: macOS drops other keys' keyup while Command is
  // held, and a lost focus or lock drops the rest, so they are released by hand then.
  const held = new Set();
  const releaseHeld = () => {
    for (const code of held) send("key", code, 0, 0);
    held.clear();
  };
  const onKey = (event) => {
    const code = EVDEV[event.code];
    const down = event.type === "keydown";
    if (code === undefined) {
      // No key of the game's. The UI gets it, and is told whether it repeats: the key before it
      // may have been held, with its release lost.
      send("other-key", 0, down ? 1 : 0, event.repeat ? 1 : 0);
      return;
    }
    const taken = send("key", code, down ? 1 : 0, event.repeat ? 1 : 0);
    if (taken && down) held.add(code);
    if (!down) held.delete(code);
    if (!down && (event.code === "MetaLeft" || event.code === "MetaRight")) releaseHeld();
    keep(event, taken);
  };
  addEventListener("keydown", onKey, true);
  addEventListener("keyup", onKey, true);
  // Buttons whose press the canvas saw: it sees their release too, or the press never ends there.
  const shown = new Set();
  const onButton = (event) => {
    if (event.pointerType && event.pointerType !== "mouse") return;
    const button = BUTTONS[event.button];
    if (button === undefined) return;
    const down = event.type === "pointerdown";
    const taken = send("button", button, down ? 1 : 0);
    // Captured, but the browser refused the pointer lock (asked outside a gesture) or has not
    // given it yet: the cursor is on the page, over whatever is drawn on the picture. The canvas
    // sees the press as well as the game then, so a notice there can be dismissed (#187); on the
    // picture itself it only asks for the capture that is already held.
    const pass = down ? !taken || !document.pointerLockElement : shown.delete(button);
    if (down && pass) shown.add(button);
    if (!pass) keep(event, taken);
    if (down && wantLock && !document.pointerLockElement) media.lockPointer();
  };
  addEventListener("pointerdown", onButton, true);
  addEventListener("pointerup", onButton, true);
  addEventListener("pointermove", (event) => {
    if (event.pointerType && event.pointerType !== "mouse") return;
    const taken = document.pointerLockElement
      ? send("delta", event.movementX, event.movementY)
      : send("move", event.clientX, event.clientY);
    keep(event, taken);
  }, true);
  addEventListener("wheel", (event) => {
    const lines = event.deltaMode === 1 ? 1 : event.deltaMode === 2 ? 3 : 0;
    const dx = lines ? event.deltaX * lines : event.deltaX;
    const dy = lines ? event.deltaY * lines : event.deltaY;
    keep(event, send("wheel", dx, dy, lines ? 0 : 1));
  }, { capture: true, passive: false });
  addEventListener("contextmenu", (event) => {
    if (document.pointerLockElement || wantLock) event.preventDefault();
  }, true);
  // The browser ended the capture: held keys go up, and core's policy hears it (`unlocked`), so
  // the model, the HUD and the pads follow. The policy then asks for the pointer back itself
  // (`unlockPointer`), which is what ends a pointer lock still held.
  const captureLost = () => {
    if (!wantLock) return;
    wantLock = false;
    releaseHeld();
    send("unlocked");
  };
  document.addEventListener("pointerlockchange", () => {
    if (!document.pointerLockElement) captureLost();
    syncKeyboardLock();
  });
  document.addEventListener("fullscreenchange", () => {
    // Out of full screen by a route the page did not ask for (the browser's own exit, the window's
    // button, `exitFullscreen`): the browser may keep the pointer lock, so the capture is released
    // as Escape releases it (#197). An exit the page asked for leaves the capture as it is.
    if (document.fullscreenElement == null && !exitAsked) captureLost();
    exitAsked = false;
    syncKeyboardLock();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) releaseHeld();
  });
  addEventListener("blur", () => {
    releaseHeld();
    send("blur");
  });
  addEventListener("focus", () => send("focus"));
}
