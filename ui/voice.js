/**
 * Composer voice capture and reply read-aloud helpers.
 *
 * Recording happens in the webview with getUserMedia and is encoded here as
 * 16 kHz mono 16-bit PCM WAV, which is what the local speech programs take.
 * The bytes go to the Tauri command layer; nothing is uploaded.
 */

/** Sample rate every local STT runner accepts. */
export const VOICE_SAMPLE_RATE = 16_000;

/** Longest single recording; the Rust side caps the bytes again. */
export const MAX_VOICE_SECONDS = 120;

/** @param {number} seconds */
export function formatRecordingTime(seconds) {
  const value = Number(seconds);
  const total = Number.isFinite(value) ? Math.max(0, Math.floor(value)) : 0;
  const minutes = Math.floor(total / 60);
  const rest = total % 60;
  return `${minutes}:${String(rest).padStart(2, "0")}`;
}

/**
 * Average-sample groups of input frames down to the target rate.
 * Speech at 16 kHz is the contract; this keeps aliasing low enough for STT.
 * @param {Float32Array} input
 * @param {number} inputRate
 * @param {number} [outputRate]
 */
export function resamplePcm(input, inputRate, outputRate = VOICE_SAMPLE_RATE) {
  const inRate = Number(inputRate) || 0;
  if (!input?.length) return new Float32Array(0);
  if (!(inRate > 0) || inRate === outputRate) return new Float32Array(input);
  const ratio = inRate / outputRate;
  const length = Math.max(1, Math.floor(input.length / ratio));
  const out = new Float32Array(length);
  for (let i = 0; i < length; i += 1) {
    const start = Math.floor(i * ratio);
    const end = Math.min(input.length, Math.floor((i + 1) * ratio));
    let sum = 0;
    for (let j = start; j < end; j += 1) sum += input[j];
    out[i] = end > start ? sum / (end - start) : 0;
  }
  return out;
}

/**
 * Encode mono float samples as a RIFF/WAVE PCM16 file.
 * @param {Float32Array} samples
 * @param {number} [sampleRate]
 * @returns {ArrayBuffer}
 */
export function encodePcm16Wav(samples, sampleRate = VOICE_SAMPLE_RATE) {
  const frames = samples?.length || 0;
  const buffer = new ArrayBuffer(44 + frames * 2);
  const view = new DataView(buffer);
  const writeAscii = (offset, text) => {
    for (let i = 0; i < text.length; i += 1) view.setUint8(offset + i, text.charCodeAt(i));
  };
  writeAscii(0, "RIFF");
  view.setUint32(4, 36 + frames * 2, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // mono
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true); // byte rate
  view.setUint16(32, 2, true); // block align
  view.setUint16(34, 16, true); // bits per sample
  writeAscii(36, "data");
  view.setUint32(40, frames * 2, true);
  let offset = 44;
  for (let i = 0; i < frames; i += 1) {
    const clamped = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(offset, clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff, true);
    offset += 2;
  }
  return buffer;
}

/**
 * Turn a captured clip into the base64 payload the IPC command expects.
 * @param {ArrayBuffer} buffer
 */
export function wavToBase64(buffer) {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/**
 * Map a failed transcription into an actionable hint.
 * @param {unknown} error
 */
export function voiceSetupHint(error) {
  const text = String(error?.message || error || "").toLowerCase();
  if (!text) return null;
  if (text.includes("not installed") || text.includes("no runner") || text.includes("missing runner")) {
    return "Speech is optional. Set up Voice in Settings → Voice, then try the mic again.";
  }
  if (text.includes("permission") || text.includes("not allowed") || text.includes("denied")) {
    return "Keel needs microphone access for this recording. Check your system privacy settings for Keel Desktop.";
  }
  if (text.includes("source") || text.includes("device")) {
    return "No microphone was found. Plug one in or check the system input device.";
  }
  return null;
}

/**
 * A speech pack can serve a capability only when its model files are installed
 * and a local runner command is registered — the same pair Settings manages.
 * @param {Array<{capability?: string, installed?: boolean, runner_path?: string}>} packs
 * @param {"stt"|"tts"} capability
 */
export function speechReady(packs, capability = "stt") {
  return (Array.isArray(packs) ? packs : []).some(
    (pack) =>
      pack &&
      pack.capability === capability &&
      Boolean(pack.installed) &&
      Boolean(pack.runner_path),
  );
}

/**
 * Start microphone capture. The returned controller stops into a WAV ArrayBuffer.
 *
 * @param {{ maxSeconds?: number, onTick?: (seconds: number) => void, onLimit?: () => void }} [options]
 */
export async function startVoiceCapture(options = {}) {
  const maxSeconds = Number(options.maxSeconds) > 0 ? Number(options.maxSeconds) : MAX_VOICE_SECONDS;
  const onTick = typeof options.onTick === "function" ? options.onTick : () => {};
  const onLimit = typeof options.onLimit === "function" ? options.onLimit : () => {};
  if (!navigator.mediaDevices?.getUserMedia) {
    throw new Error("This window cannot record audio. Install a desktop build with microphone support.");
  }
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
  });
  const AudioCtx = window.AudioContext || window.webkitAudioContext;
  if (!AudioCtx) {
    stream.getTracks().forEach((track) => track.stop());
    throw new Error("This window cannot process audio.");
  }
  const context = new AudioCtx();
  if (context.state === "suspended") await context.resume?.();
  const source = context.createMediaStreamSource(stream);
  const processor = context.createScriptProcessor(4096, 1, 1);
  const chunks = [];
  let frames = 0;
  let settled = false;

  processor.onaudioprocess = (event) => {
    if (settled) return;
    const channel = event.inputBuffer.getChannelData(0);
    chunks.push(new Float32Array(channel));
    frames += channel.length;
  };
  source.connect(processor);
  processor.connect(context.destination);

  const startedAt = Date.now();
  const timer = setInterval(() => {
    const seconds = (Date.now() - startedAt) / 1000;
    onTick(seconds);
    if (seconds >= maxSeconds) {
      clearInterval(timer);
      onLimit();
      if (!settled) controller.stop();
    }
  }, 250);

  const flatten = () => {
    const all = new Float32Array(frames);
    let offset = 0;
    for (const chunk of chunks) {
      all.set(chunk, offset);
      offset += chunk.length;
    }
    return all;
  };

  const teardown = () => {
    settled = true;
    clearInterval(timer);
    processor.onaudioprocess = null;
    try { source.disconnect(); } catch { /* already detached */ }
    try { processor.disconnect(); } catch { /* already detached */ }
    stream.getTracks().forEach((track) => track.stop());
    context.close?.().catch?.(() => {});
  };

  const controller = {
    /** @returns {Promise<ArrayBuffer>} */
    stop() {
      if (settled) return Promise.resolve(encodePcm16Wav(new Float32Array(0)));
      const rate = context.sampleRate || VOICE_SAMPLE_RATE;
      const mono = flatten();
      teardown();
      const resampled = resamplePcm(mono, rate, VOICE_SAMPLE_RATE);
      return Promise.resolve(encodePcm16Wav(resampled, VOICE_SAMPLE_RATE));
    },
    cancel() {
      if (settled) return;
      teardown();
    },
    /** Seconds elapsed so far. */
    seconds() {
      return (Date.now() - startedAt) / 1000;
    },
  };

  return controller;
}
