// What check-play-drawing.mjs puts into the page before its own scripts run, so that every run draws the same and nothing of
// the Mac is touched: a fixed day, no clipboard, no real pointer lock or full screen, and a stand-in for a session's host.

/** Runs inside the page (it is sent there as text), so it uses nothing from outside itself. */
function standIns({ now, video, width, height }) {
  const RealDate = Date;
  const shift = now - RealDate.now();
  globalThis.Date = class extends RealDate {
    constructor(...parts) {
      if (parts.length) super(...parts);
      else super(RealDate.now() + shift);
    }
    static now() {
      return RealDate.now() + shift;
    }
  };

  const refuse = async () => {
    throw new DOMException("off in this check", "NotAllowedError");
  };
  const replace = (type, name, descriptor) =>
    Object.defineProperty(type.prototype, name, { configurable: true, ...descriptor });
  replace(Navigator, "clipboard", { value: { read: refuse, readText: refuse, write: refuse, writeText: refuse } });
  document.execCommand = () => false;
  Element.prototype.requestFullscreen = refuse;
  replace(Navigator, "keyboard", {
    value: { lock: async () => {}, unlock() {}, getLayoutMap: async () => new Map() },
  });

  // A pointer lock that only the page believes in: the real one would hold the Mac's mouse.
  let holder = null;
  const hold = (element) => {
    holder = element;
    setTimeout(() => document.dispatchEvent(new Event("pointerlockchange")));
  };
  replace(Document, "pointerLockElement", { get: () => holder });
  Element.prototype.requestPointerLock = async function () {
    hold(this);
  };
  Document.prototype.exitPointerLock = () => {
    if (holder) hold(null);
  };

  // The session's signalling: it offers a video at once and takes every answer.
  const RealWebSocket = globalThis.WebSocket;
  globalThis.WebSocket = class {
    static OPEN = 1;
    readyState = 0;
    constructor(url) {
      if (!/signal/.test(url)) return new RealWebSocket(url);
      setTimeout(() => {
        this.readyState = 1;
        this.onopen?.({});
        const offer = JSON.stringify({ type: "offer", pc: "video", sdp: "v=0" });
        setTimeout(() => this.onmessage?.({ data: offer }), 50);
      }, 50);
    }
    send() {}
    close() {
      this.readyState = 3;
    }
  };

  // The session's peer: a video of four coloured quarters, and an input channel that answers pings.
  globalThis.RTCPeerConnection = class {
    iceConnectionState = "new";
    connectionState = "new";
    frames = 0;
    setConfiguration() {}
    async setRemoteDescription() {}
    async addIceCandidate() {}
    async createAnswer() {
      return { type: "answer", sdp: "v=0" };
    }
    close() {}
    async setLocalDescription() {
      setTimeout(() => this.connect(), 50);
    }
    connect() {
      this.iceConnectionState = this.connectionState = "connected";
      this.oniceconnectionstatechange?.();
      this.onconnectionstatechange?.();
      const canvas = Object.assign(document.createElement("canvas"), { width, height });
      const pen = canvas.getContext("2d");
      const draw = () =>
        video.forEach((colour, i) => {
          pen.fillStyle = `rgb(${colour})`;
          pen.fillRect(((i % 2) * width) / 2, ((i >> 1) * height) / 2, width / 2, height / 2);
        });
      draw();
      setInterval(draw, 33);
      const stream = canvas.captureStream(30);
      this.ontrack?.({ track: stream.getVideoTracks()[0], streams: [stream], receiver: {} });
      const channel = {
        label: "input",
        ordered: true,
        maxRetransmits: null,
        readyState: "open",
        close() {},
        send(text) {
          if (typeof text !== "string") return;
          const { t, id, tc } = JSON.parse(text);
          if (t === "ping") setTimeout(() => channel.onmessage?.({ data: JSON.stringify({ t: "pong", id, tc }) }), 1);
        },
      };
      this.ondatachannel?.({ channel });
      setTimeout(() => channel.onopen?.({}), 20);
    }
    async getStats() {
      this.frames += 30;
      const video = {
        type: "inbound-rtp",
        kind: "video",
        timestamp: performance.now(),
        packetsReceived: this.frames * 4,
        packetsLost: 0,
        framesDecoded: this.frames,
        framesReceived: this.frames,
        framesDropped: 0,
        bytesReceived: this.frames * 9000,
        totalDecodeTime: this.frames / 1000,
      };
      return new Map([["video", video]]);
    }
  };
}

export const pageScript = (options) => `(${standIns})(${JSON.stringify(options)});`;
