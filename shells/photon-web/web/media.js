// The browser media engine's page half (#23): WebRTC and the signaling socket, which only the
// page's thread can hold (RTCPeerConnection is not available in workers).
//
// Core's player runs on a worker; its media candidate (`src/media.rs`) hands commands to this
// module through `globalThis.photonMedia` and gets events back through the module's
// `photon_media_event` export. Every rule (when to restart ICE, what a close code means, when the
// stream is revealed) is core's: this file only performs the protocol (`protocol/signaling.md`:
// the host offers, the client answers, trickle ICE both ways, `pc` "video" or "audio") and reports
// what happened.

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

/** How long a `restart_ice` waits before another may be sent for the same `pc` on the same
 *  socket (amendment 111: the host's 15 s bound on an unanswered restart offer). */
/** Host → client message types this page handles, declared on every answer (amendment 111). A
 *  rebuilt peer is a new peer to the host, so its first answer declares them again. */
export const ANSWER_ACCEPTS = Object.freeze(["transport_failed"]);
const RESTART_WAIT_MS = 15000;
/** Audio-only `transport_failed` waits for this much input silence before rebuilding. */
const AUDIO_REBUILD_IDLE_MS = 3000;
/** Maximum time an audio-only `transport_failed` waits before rebuilding anyway. */
const AUDIO_REBUILD_MAX_WAIT_MS = 10000;

class Session {
  constructor({ gen, url, iceServers, offers }) {
    this.gen = gen;
    this.iceServers = iceServers ?? [];
    this.pcs = { video: null, audio: null };
    this.offerEpoch = { video: 0, audio: 0 };
    this.inbound = { video: Promise.resolve(), audio: Promise.resolve() };
    this.interrupted = { video: false, audio: false };
    this.failed = { video: false, audio: false };
    this.connFailed = { video: false, audio: false };
    // Peers whose host transport failed (amendment 111): no further `restart_ice`, and offers
    // for them are dropped until a rebuild replaces the peer connections.
    this.transportFailed = { video: false, audio: false };
    // A peer-connection rebuild is under way: drop offers and `restart_ice` until
    // `reattach({ rebuild: true })` closes the old peers and opens the replacement socket.
    this.replacing = false;
    // Which current peers have seen DTLS establish (connectionState `connected`). Until one
    // has, a `transport_failed` for its pc may still be about the transport it replaces
    // (amendment 111, third erratum), so it does not start another rebuild.
    this.dtlsUp = { video: false, audio: false };
    // Counts peer-connection sets: work queued for one set never touches the next.
    this.peerSet = 0;
    // Pending rebuild for an audio-only `transport_failed`, waiting for 3 s of no input
    // (at most 10 s).
    this.audioRebuild = null;
    // One `restart_ice` per peer connection at a time (accreleus/quasar#1774), per socket, and at
    // least `RESTART_WAIT_MS` between `restart_ice` for the same `pc` on the same socket
    // (amendment 111).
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
    this.connect(url, offers, false, false);
  }

  /** The video receiver's figures since the last look, for core's stream health and the HUD. */
  async sample() {
    const peer = this.pcs.video;
    if (!peer || this.closed) return;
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
    if (this.closed) return;
    // Everything the video peer receives, for core's media-silence watch (amendment 110): RTP,
    // the host's RTCP sender reports (they keep coming on a static screen) and input replies.
    // Only a path that carries nothing stops all three.
    const media = (inbound?.packetsReceived ?? 0) + reports + this.pongs;
    // Watched: on screen, and the stream has shown a picture (a launch still waiting for its
    // first frame is the loader's, not a stall).
    const watched = globalThis.document?.visibilityState !== "hidden" && this.presented > 0;
    emit(this.gen, "media", media, watched);
    // A host that answers no input ping: the transport's own round trip stands in for it.
    if (pairRtt !== null && !(performance.now() - (this.lastPong ?? -Infinity) < 3000)) {
      emit(this.gen, "rtt", pairRtt);
    }
    if (!inbound) return;
    const now = {
      presented: this.presented,
      at: inbound.timestamp,
      frames: inbound.framesDecoded ?? 0,
      bytes: inbound.bytesReceived ?? 0,
      decode: inbound.totalDecodeTime ?? 0,
      lost: inbound.packetsLost ?? 0,
    };
    const last = this.last;
    this.last = now;
    if (!last || now.at <= last.at) return;
    const seconds = (now.at - last.at) / 1000;
    const frames = Math.max(0, now.frames - last.frames);
    const presented = Math.max(0, now.presented - last.presented);
    emit(this.gen, "stats", {
      seconds,
      frames,
      intervalMs: presented > 0 ? (seconds * 1000) / presented : null,
      kbps: ((now.bytes - last.bytes) * 8) / 1000 / seconds,
      decodeMs: frames > 0 ? ((now.decode - last.decode) * 1000) / frames : null,
      lost: Math.max(0, now.lost - last.lost),
    });
  }

  /** Open the signaling socket. `offers`: the peers to ask for an offer once it is open
   *  (`restart_ice`); `reattaching`: a replacement socket; `rebuild`: peer connections were
   *  recreated for this attach (`ReattachMode::Rebuild`). */
  connect(url, offers, reattaching, rebuild = false) {
    const ws = new WebSocket(url);
    this.ws = ws;
    // A request on the old socket is gone with it: the new one starts with no request waiting.
    this.restartCancel("video");
    this.restartCancel("audio");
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
        if (this.replacing || this.transportFailed[pc]) return;
        const epoch = ++this.offerEpoch[pc];
        // The request this offer answers, if one was waiting on this socket.
        const restart = this.restarts[pc];
        if (restart) restart.answering = true;
        const offerSeq = Number.isSafeInteger(message.offer_seq) && message.offer_seq > 0
          ? message.offer_seq
          : undefined;
        emit(this.gen, "sdp", pc, "host_offer", message.sdp);
        const set = this.peerSet;
        this.inOrder(pc, () => this.answer(pc, message.sdp, epoch, restart, offerSeq, set));
      } else if (message.type === "ice" && message.candidate) {
        if (this.replacing || this.transportFailed[pc]) return;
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
      } else if (message.type === "transport_failed") {
        this.onTransportFailed(pc, message.reason);
      } else if (message.type === "error") {
        // The host refused or failed: the request is no longer unanswered, though the same-socket
        // spacing still applies.
        this.restartAnswered(pc);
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

  async answer(pc, sdp, epoch, restart, offerSeq, set = this.peerSet) {
    const superseded = () =>
      set !== this.peerSet || epoch !== this.offerEpoch[pc] || this.closed || this.replacing ||
      this.transportFailed[pc];
    // Queued behind other work, an offer can come due after a rebuild: it never reaches the
    // rebuilt peer.
    if (superseded()) return;
    try {
      const peer = this.peer(pc);
      await peer.setRemoteDescription({ type: "offer", sdp });
      if (superseded()) return;
      const answer = await peer.createAnswer();
      if (superseded()) return;
      await peer.setLocalDescription(answer);
      if (superseded()) return;
      const reply = { type: "answer", pc, sdp: answer.sdp };
      if (offerSeq !== undefined) reply.offer_seq = offerSeq;
      // Amendment 111: the host sends a peer only the host → client types its answer lists.
      reply.accepts = [...ANSWER_ACCEPTS];
      const sent = this.send(reply);
      if (sent) this.restartAnswered(pc, restart);
      else if (restart && this.restarts[pc] === restart) restart.answering = false;
      emit(this.gen, "sdp", pc, "client_answer", answer.sdp);
    } catch (error) {
      if (superseded()) return;
      this.restartAnswered(pc, restart);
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

  /** Host reported `transport_failed` for `pc` (amendment 111). */
  onTransportFailed(pc, reason) {
    if (this.closed || this.transportFailed[pc]) return;
    const detail = typeof reason === "string" && reason.length > 0 ? reason : "ice_failed";
    if (!this.dtlsUp[pc]) {
      // DTLS has not established on this peer connection yet, so the report may be about the
      // transport it replaces (its first answer is not applied, or was lost or superseded):
      // the attach goes on, bounded by the recovery ladder and the media-silence watch
      // (amendment 111, third erratum).
      console.warn(`photon-web: transport_failed on ${pc} (${detail}) before DTLS on this peer; ignored`);
      return;
    }
    this.transportFailed[pc] = true;
    this.restartCancel(pc);
    this.pendingRestart[pc] = false;
    this.offerEpoch[pc] += 1;
    console.warn(`photon-web: host reported transport_failed on ${pc} (${detail})`);
    if (pc === "video") {
      this.startTransportRebuild("video");
    } else if (!this.replacing) {
      this.scheduleAudioRebuild();
    }
  }

  /** Begin replacing every peer connection after `transport_failed`. */
  startTransportRebuild(pc) {
    this.cancelAudioRebuild();
    if (this.replacing || this.closed) return;
    this.replacing = true;
    this.restartCancel("video");
    this.restartCancel("audio");
    this.pendingRestart = { video: false, audio: false };
    this.offerEpoch.video += 1;
    this.offerEpoch.audio += 1;
    emit(this.gen, "transport-failed", pc);
  }

  /** Wait until no input has been sent for 3 s, and at most 10 s, before rebuilding for audio. */
  scheduleAudioRebuild() {
    if (this.audioRebuild || this.replacing || this.closed) return;
    const fire = () => this.startTransportRebuild("audio");
    this.audioRebuild = {
      idle: setTimeout(fire, AUDIO_REBUILD_IDLE_MS),
      max: setTimeout(fire, AUDIO_REBUILD_MAX_WAIT_MS),
    };
  }

  cancelAudioRebuild() {
    if (!this.audioRebuild) return;
    clearTimeout(this.audioRebuild.idle);
    clearTimeout(this.audioRebuild.max);
    this.audioRebuild = null;
  }

  /** `pc`'s peer is dead: tell core once per failure (re-armed when it connects again). */
  iceFailed(pc) {
    this.interrupted[pc] = true;
    if (pc === "video") {
      this.cancelAudioRebuild();
      this.replacing = true;
      this.restartCancel("video");
      this.restartCancel("audio");
      this.pendingRestart = { video: false, audio: false };
      this.offerEpoch.video += 1;
      this.offerEpoch.audio += 1;
    }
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
        // `connected` needs DTLS up as well as ICE.
        this.dtlsUp[pc] = true;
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
        // As little playout delay as the browser allows: this is interactive.
        try {
          if ("playoutDelayHint" in event.receiver) event.receiver.playoutDelayHint = 0;
          if ("jitterBufferTarget" in event.receiver) event.receiver.jitterBufferTarget = 0;
        } catch {
          // Not every browser takes them.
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
    const seen = () => {
      if (this.firstFrame || this.closed) return;
      this.firstFrame = true;
      emit(this.gen, "frame");
    };
    if ("requestVideoFrameCallback" in video) {
      const each = () => {
        if (this.closed || !this.watching) return;
        seen();
        this.presented += 1;
        this.frameCallbackId = video.requestVideoFrameCallback(each);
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
    clearInterval(this.pinger);
    this.pinger = null;
    this.pings = null;
    this.channel = null;
    this.offerEpoch.video += 1;
    this.offerEpoch.audio += 1;
    this.inbound = { video: Promise.resolve(), audio: Promise.resolve() };
    this.up = { video: false, audio: false };
    this.interrupted = { video: false, audio: false };
    this.failed = { video: false, audio: false };
    this.connFailed = { video: false, audio: false };
    this.transportFailed = { video: false, audio: false };
    this.replacing = false;
    this.dtlsUp = { video: false, audio: false };
    this.peerSet += 1;
    this.cancelAudioRebuild();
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

  /** Ask the host for a fresh offer on `pc`. At most one unanswered `restart_ice` per `pc` per
   *  socket, and at least `RESTART_WAIT_MS` between `restart_ice` for the same `pc` on the same
   *  socket (amendment 111). A further request during that window rides on it and goes out once
   *  both the answer (or 15 s lapse) and the 15 s spacing are satisfied. A request while the
   *  socket is not open goes when it opens. */
  restartIce(pc) {
    if (this.closed || this.replacing || this.transportFailed[pc]) return;
    const waiting = this.restarts[pc];
    if (waiting) {
      waiting.again = true;
      return;
    }
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      this.pendingRestart[pc] = true;
      return;
    }
    const restart = { again: false, answering: false, cooled: false, timer: 0 };
    restart.timer = setTimeout(() => {
      if (this.restarts[pc] !== restart) return;
      restart.cooled = true;
      if (restart.answering) return;
      this.restarts[pc] = null;
      if (restart.again) this.restartIce(pc);
    }, RESTART_WAIT_MS);
    this.restarts[pc] = restart;
    this.send({ type: "restart_ice", pc });
  }

  /** The offer for `restart` was answered (or refused by the host): clear its in-flight flag, and
   *  if the 15 s same-socket spacing has already elapsed, finish the wait and send any queued
   *  repeat. With `restart`, only if that is still the active entry on this socket. */
  restartAnswered(pc, restart) {
    const waiting = this.restarts[pc];
    if (!waiting || (restart !== undefined && restart !== waiting)) return;
    waiting.answering = false;
    if (!waiting.cooled) return;
    this.restarts[pc] = null;
    if (waiting.again) this.restartIce(pc);
  }

  /** Cancel any waiting or repeated `restart_ice` on `pc` (new socket, `transport_failed`, or
   *  session stop). */
  restartCancel(pc) {
    const waiting = this.restarts[pc];
    if (!waiting) return;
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
    if (this.audioRebuild) {
      clearTimeout(this.audioRebuild.idle);
      this.audioRebuild.idle = setTimeout(
        () => this.startTransportRebuild("audio"),
        AUDIO_REBUILD_IDLE_MS,
      );
    }
    if (this.channel && this.channel.readyState === "open") this.channel.send(text);
  }

  holdAudio(held) {
    this.audioHeld = held;
    const audio = document.getElementById("play-audio");
    if (audio) audio.muted = held;
  }

  stop() {
    this.closed = true;
    this.cancelAudioRebuild();
    this.restartCancel("video");
    this.restartCancel("audio");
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
    return toggleFullscreen(globalThis.document);
  },
  /** The connected standard-mapping pads, for core's router (`src/input.rs`), as JSON. */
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

/** `document`'s full screen, toggled on its root element. */
export function toggleFullscreen(doc) {
  if (!doc) return "none";
  const refused = (error) => console.warn("photon-web: full screen was refused:", String(error?.message ?? error));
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

/** Controllers already reported as unreadable (warned once each). */
const unmappedPads = new Set();

/**
 * The Gamepad API's pads as core reads them: connected pads with the W3C "standard" mapping
 * (others have no known layout), each `{ index, id, buttons, axes }` with button values `0..1`.
 */
export function gamepadReport(pads) {
  const report = [];
  for (const pad of Array.from(pads ?? [])) {
    if (!pad || pad.connected === false) continue;
    if (pad.mapping !== "standard") {
      const id = String(pad.id ?? "");
      if (!unmappedPads.has(id)) {
        unmappedPads.add(id);
        console.warn("photon-web: a controller with no standard layout is not read:", id);
      }
      continue;
    }
    report.push({
      index: pad.index,
      id: String(pad.id ?? ""),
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
    if (code === undefined) return;
    const down = event.type === "keydown";
    const taken = send("key", code, down ? 1 : 0, event.repeat ? 1 : 0);
    if (taken && down) held.add(code);
    if (!down) held.delete(code);
    if (!down && (event.code === "MetaLeft" || event.code === "MetaRight")) releaseHeld();
    keep(event, taken);
  };
  addEventListener("keydown", onKey, true);
  addEventListener("keyup", onKey, true);
  const onButton = (event) => {
    if (event.pointerType && event.pointerType !== "mouse") return;
    const button = BUTTONS[event.button];
    if (button === undefined) return;
    keep(event, send("button", button, event.type === "pointerdown" ? 1 : 0));
    if (event.type === "pointerdown" && wantLock && !document.pointerLockElement) media.lockPointer();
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
  document.addEventListener("pointerlockchange", () => {
    if (!document.pointerLockElement && wantLock) {
      wantLock = false;
      releaseHeld();
      send("unlocked");
    }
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
