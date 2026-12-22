// The browser media engine's WebTransport path (#23), loaded by media.js only when a session was
// planned onto WebTransport (`protocol/transport-webtransport.md`).
//
// The connection is the page's (`WebTransport` exists only here); every rule is core's: the
// module's `photon_wt_*` exports run core's sans-IO machine (src/wt.rs) on each control-stream
// read, each datagram and a 4 ms tick, and call back through `globalThis.photonWt` with what to
// send, the configuration, whole access units and Opus packets (decoded and presented by
// wt-media.js on a canvas under the GPUI canvas), the round trip and the close. This file keeps
// the connection: connect with the launch's certificate hashes, a `session_not_ready` retry with
// the same token, and the fallback to WebRTC (`control-api.md` §Transport fallback), which it
// reports to core (`wt-fallback`) before media.js attaches the session's signaling.
//
// @WT_MEDIA@ is filled in by scripts/web/build-play.sh with the hashed URL.
import { createWtMedia } from "@WT_MEDIA@";

/** One attempt: session up and `hello` sent, within this (the machine then bounds hello_ack). */
const READY_MS = 10000;
/** `session_not_ready`: the same token again after this long, at most this many times, and the
 *  whole connect within the deadline (the native session's values). */
const NOT_READY_RETRY_MS = 250;
const NOT_READY_RETRIES = 40;
const CONNECT_DEADLINE_MS = 60000;
/** The machine's timers. */
const TICK_MS = 4;
/** The launch's signaling token (60 s) is still good for a fallback this long after the attach;
 *  later, core mints a fresh one first (`needs_signaling`). */
const SIGNALING_FRESH_MS = 45000;
/** A `bye` gets this long to leave before the connection closes. */
const BYE_FLUSH_MS = 100;

/** Sessions by generation, for the module's callbacks. */
const sessions = new Map();

function base64Bytes(text) {
  const raw = atob(text);
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i += 1) out[i] = raw.charCodeAt(i);
  return out;
}

/** The canvas the decoded pictures are drawn on, under GPUI's (placed by media.js). */
export function canvasElement() {
  let canvas = /** @type {HTMLCanvasElement | null} */ (document.getElementById("play-wt"));
  if (!canvas) {
    canvas = document.createElement("canvas");
    canvas.id = "play-wt";
    Object.assign(canvas.style, {
      position: "fixed", inset: "0", zIndex: "0", width: "100%", height: "100%",
      display: "none", background: "#000", objectFit: "contain",
    });
    const video = document.getElementById("play-video");
    document.body.insertBefore(canvas, video ?? document.body.firstChild);
  }
  return canvas;
}

// The module's callbacks (src/wt.rs `photonWt`): bytes it hands over are views on the module's
// shared memory, copied before any asynchronous use.
globalThis.photonWt = {
  sendControl(gen, bytes) {
    sessions.get(gen)?.writeControl(bytes.slice());
  },
  sendDatagram(gen, bytes) {
    sessions.get(gen)?.writeDatagram(bytes.slice());
  },
  configured(gen, json) {
    sessions.get(gen)?.configured(JSON.parse(json));
  },
  unit(gen, keyframe, recovery, configId, frameSeq, ts90k, captureUs, data) {
    sessions.get(gen)?.media.unit({ keyframe, recovery, configId, frameSeq, ts90k, captureUs, data: data.slice() });
  },
  audio(gen, packetSeq, ts48k, captureUs, data) {
    sessions.get(gen)?.media.audio({ packetSeq, ts48k, captureUs, data: data.slice() });
  },
  pong(gen, rttMs) {
    sessions.get(gen)?.emit("rtt", rttMs);
  },
  closed(gen, json) {
    sessions.get(gen)?.machineClosed(JSON.parse(json));
  },
};

export class WtSession {
  /**
   * @param {{ gen: number, wt: { url: string, token: string, sessionId: string,
   *           certHashes: { algorithm: string, value: string }[] },
   *           glue: any, emit: (kind: string, ...fields: any[]) => void,
   *           fallBack: (needsSignaling: boolean) => void }} options
   */
  constructor({ gen, wt, glue, emit, fallBack }) {
    this.gen = gen;
    this.coords = wt;
    this.glue = glue;
    this.emit = emit;
    this.onFallBack = fallBack;
    this.attachedAt = performance.now();
    this.closed = false;
    this.stopping = false;
    this.up = false;
    this.attempts = 0;
    this.connection = null;
    this.writer = null;
    this.datagramWriter = null;
    this.ticker = 0;
    this.statsTimer = 0;
    this.lastStats = null;
    this.audioHeld = false;
    this.inputs = 0;
    this.worstTick = 0;
    this.lastTick = 0;
    this.media = createWtMedia({
      canvas: canvasElement(),
      report: (kind, ...fields) => this.mediaReport(kind, ...fields),
    });
    sessions.set(gen, this);
    // Sound may start suspended (no gesture yet): the next press resumes it.
    this.resume = () => this.media.resumeAudio();
    addEventListener("pointerdown", this.resume, { capture: true });
    addEventListener("keydown", this.resume, { capture: true });
    void this.connect();
  }

  /** One connection; `session_not_ready` comes back through `machineClosed` and retries. */
  async connect() {
    if (this.closed) return;
    this.attempts += 1;
    console.info(`photon-web: WebTransport connect, attempt ${this.attempts}`);
    let wt;
    try {
      const hashes = this.coords.certHashes.map((h) => ({ algorithm: h.algorithm, value: base64Bytes(h.value) }));
      wt = new WebTransport(this.coords.url, hashes.length ? { serverCertificateHashes: hashes } : {});
    } catch (error) {
      return this.fallBack("connect_failed", `WebTransport: ${error?.message ?? error}`);
    }
    this.connection = wt;
    wt.closed.then(
      (info) => this.connectionClosed(wt, `closed (${info?.closeCode ?? "no code"}${info?.reason ? `: ${info.reason}` : ""})`, info?.closeCode),
      (error) => this.connectionClosed(wt, `failed: ${error?.message ?? error}`),
    );
    let timer = 0;
    try {
      const ready = await Promise.race([
        wt.ready.then(() => true),
        new Promise((resolve) => { timer = setTimeout(() => resolve(false), READY_MS); }),
      ]);
      clearTimeout(timer);
      if (this.closed || wt !== this.connection) return;
      if (!ready) return this.fallBack("connect_timeout", "the WebTransport session did not come up in 10 s");
      const dg = wt.datagrams;
      if (!dg?.readable || !(dg.writable ?? dg.createWritable)) {
        return this.fallBack("connect_failed", "this browser's WebTransport has no datagrams");
      }
      const stream = await wt.createBidirectionalStream();
      if (this.closed || wt !== this.connection) return;
      this.writer = stream.writable.getWriter();
      this.datagramWriter = (dg.writable ?? dg.createWritable()).getWriter();
      const hello = this.glue.photon_wt_open(this.gen, this.coords.token, this.coords.sessionId);
      await this.writer.write(hello.slice());
      if (this.closed || this.stopping || wt !== this.connection) return;
      void this.readControl(wt, stream.readable.getReader());
      void this.readDatagrams(wt, dg.readable.getReader());
      clearInterval(this.ticker);
      this.lastTick = performance.now();
      this.ticker = setInterval(() => {
        if (this.closed || wt !== this.connection) return;
        const at = performance.now();
        const gap = at - this.lastTick;
        this.lastTick = at;
        if (gap > this.worstTick) this.worstTick = gap;
        // The machine's clock is this timer: a long gap stalls feedback and pings (the agent reads
        // that as congestion). Said once per stall, for diagnosis.
        if (gap > 500) console.warn(`photon-web: the WebTransport tick stalled ${Math.round(gap)} ms (hidden: ${document.hidden})`);
        this.glue.photon_wt_tick(this.gen);
      }, TICK_MS);
    } catch (error) {
      clearTimeout(timer);
      if (this.closed || wt !== this.connection) return;
      this.fallBack("connect_failed", `WebTransport: ${error?.message ?? error}`);
    }
  }

  async readControl(wt, reader) {
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (this.closed || wt !== this.connection) return;
        if (done) {
          this.glue.photon_wt_transport_closed(this.gen, "the control stream ended");
          return;
        }
        this.glue.photon_wt_control(this.gen, value);
      }
    } catch (error) {
      if (!this.closed && wt === this.connection) {
        this.glue.photon_wt_transport_closed(this.gen, `control stream: ${error?.message ?? error}`);
      }
    }
  }

  async readDatagrams(wt, reader) {
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (done || this.closed || wt !== this.connection) {
          if (!this.closed) console.warn(`photon-web: the WebTransport datagram reader ended (done: ${done})`);
          return;
        }
        this.glue.photon_wt_datagram(this.gen, value);
      }
    } catch (error) {
      // The connection's close says why (`connectionClosed`).
      if (!this.closed) console.warn(`photon-web: the WebTransport datagram reader failed: ${error?.message ?? error}`);
    }
  }

  connectionClosed(wt, why, code) {
    if (this.closed || this.stopping || wt !== this.connection) return;
    // Taken over or ended (§Bye and error): the close can beat the bye; either way, stop.
    if (code === 4410 || code === 4404) {
      void this.stop();
      this.emit("close", code);
      return;
    }
    this.glue.photon_wt_transport_closed(this.gen, `the connection ${why}`);
    // No machine yet (the connection died before hello): no `closed` will come.
    if (!this.up && this.connection === wt && !this.writer) this.fallBack("connect_failed", `the connection ${why}`);
  }

  writeControl(bytes) {
    if (!this.writer) return;
    this.lastWrite = this.writer.write(bytes).catch(() => {});
  }

  writeDatagram(bytes) {
    this.datagramWriter?.write(bytes).catch(() => {});
  }

  /** A `hello_ack`: the first says the transport is up, in the terms the loader reads. */
  configured(ack) {
    if (this.closed || this.stopping) return;
    const video = ack.video ?? {};
    this.media.configure({
      configId: ack.config_id,
      codec: video.codec,
      descriptionB64: video.description_b64 ?? null,
      width: video.width,
      height: video.height,
      fps: video.fps,
      colorSpace: video.color_space ?? undefined,
    });
    // An unusable configuration falls back at once (decoder-unsupported).
    if (this.up || this.closed || this.stopping) return;
    this.up = true;
    this.media.audioConfig(ack.audio
      ? { channels: ack.audio.channels, sampleRate: ack.audio.sample_rate, ptimeMs: ack.audio.ptime_ms }
      : null);
    this.media.holdAudio(this.audioHeld);
    this.emit("opened");
    this.emit("connected", "video");
    this.emit("track", "video");
    if (ack.audio) {
      this.emit("connected", "audio");
      this.emit("track", "audio");
    }
    // Input rides the control stream: reliable and ordered.
    this.emit("channel", true, true);
    this.lastStats = null;
    clearInterval(this.statsTimer);
    this.statsTimer = setInterval(() => this.sample(), 500);
  }

  /** What wt-media.js saw. */
  mediaReport(kind, ...fields) {
    if (this.closed) return;
    if (kind === "first-frame") this.emit("frame");
    else if (kind === "need-keyframe") this.glue.photon_wt_keyframe(this.gen, String(fields[0] ?? "decode_error"));
    else if (kind === "decoder-reset") this.glue.photon_wt_decoder_reset(this.gen);
    else if (kind === "decoder-unsupported") this.fallBack("decoder_unsupported", String(fields[0] ?? ""));
    else if (kind === "audio-unsupported") console.warn("photon-web: WebTransport audio cannot be decoded here");
  }

  /** The stream's figures over the last half second, as media.js reports WebRTC's. */
  sample() {
    if (this.closed) return;
    const counters = this.media.counters();
    let machine = null;
    try {
      machine = JSON.parse(this.glue.photon_wt_stats(this.gen));
    } catch {
      // Closed meanwhile.
    }
    const now = { at: performance.now(), ...counters, bytes: machine?.bytes ?? 0, nacks: machine?.nacks ?? 0 };
    const last = this.lastStats;
    this.lastStats = now;
    // For checks and diagnosis: what the path has done so far (`<html data-photon-wt>`).
    document.documentElement.dataset.photonWt = JSON.stringify({
      ...counters, inputs: this.inputs, datagrams: machine?.datagrams ?? 0, rttMs: machine?.rttMs ?? null,
      worstTickMs: Math.round(this.worstTick), hidden: document.hidden,
    });
    if (!last || now.at <= last.at) return;
    const seconds = (now.at - last.at) / 1000;
    const frames = Math.max(0, now.framesDecoded - last.framesDecoded);
    const presented = Math.max(0, now.presented - last.presented);
    this.emit("stats", {
      seconds,
      frames,
      decoded: frames,
      presented,
      presentedRatio: frames > 0 ? presented / frames : null,
      intervalMs: presented > 0 ? (seconds * 1000) / presented : null,
      kbps: ((now.bytes - last.bytes) * 8) / 1000 / seconds,
      decodeMs: frames > 0 ? (now.decodeMsTotal - last.decodeMsTotal) / frames : null,
      lost: Math.max(0, now.nacks - last.nacks),
    });
  }

  /** The machine closed: retry the same token, fall back, or stop. */
  machineClosed(close) {
    if (this.closed || this.stopping) return;
    const elapsed = performance.now() - this.attachedAt;
    if (close.retry && !this.up && this.attempts < NOT_READY_RETRIES && elapsed < CONNECT_DEADLINE_MS) {
      this.drop();
      setTimeout(() => void this.connect(), NOT_READY_RETRY_MS);
      return;
    }
    if (close.fallback) {
      this.fallBack(close.fallback, String(close.cause ?? ""), close.protocol);
      return;
    }
    // Over for this client: taken over, the session ended, or our own bye.
    const code = close.code;
    this.stop();
    if (code) this.emit("close", code);
  }

  /** Leave the connection (no bye: the machine is already closed). */
  drop(code = 0, reason = "") {
    clearInterval(this.ticker);
    const wt = this.connection;
    if (wt) console.info(`photon-web: closing the WebTransport connection (code ${code})`);
    this.connection = null;
    this.writer = null;
    this.datagramWriter = null;
    try {
      wt?.close({ closeCode: code, reason });
    } catch {
      // Already closed.
    }
  }

  /** `control-api.md` §Transport fallback: close first, report, then WebRTC (media.js). */
  fallBack(reason, cause, protocol = false) {
    if (this.closed) return;
    const needsSignaling = performance.now() - this.attachedAt > SIGNALING_FRESH_MS;
    console.warn(`photon-web: WebTransport falls back to WebRTC (${reason}): ${cause}`);
    // Close first: no WebRTC before the WebTransport session is closed (§Falling back to WebRTC).
    void this.stop(protocol ? 4400 : 0).then(() => {
      this.emit("wt-fallback", reason, cause, needsSignaling);
      this.onFallBack(needsSignaling);
    });
  }

  input(text) {
    if (this.closed || !this.up) return;
    this.inputs += 1;
    this.glue.photon_wt_input(this.gen, text);
  }

  holdAudio(held) {
    this.audioHeld = held;
    this.media.holdAudio(held);
  }

  /** End it: `bye` (when connected), then close; the picture and sound go. Idempotent; settles
   *  once the connection is closed. */
  stop(code = 0) {
    if (this.closed || this.stopping) return Promise.resolve();
    this.stopping = true;
    // The machine's bye goes out through `sendControl`; its `closed` then finds us closed.
    try {
      this.glue.photon_wt_bye(this.gen);
    } catch {
      // The module is gone.
    }
    this.closed = true;
    sessions.delete(this.gen);
    removeEventListener("pointerdown", this.resume, { capture: true });
    removeEventListener("keydown", this.resume, { capture: true });
    clearInterval(this.statsTimer);
    // The bye (the last control write) gets a moment to leave before the close.
    const flushed = this.lastWrite
      ? Promise.race([this.lastWrite, new Promise((r) => setTimeout(r, BYE_FLUSH_MS))])
      : Promise.resolve();
    this.media.stop();
    const canvas = document.getElementById("play-wt");
    if (canvas) canvas.style.display = "none";
    return flushed.then(() => this.drop(code));
  }
}
