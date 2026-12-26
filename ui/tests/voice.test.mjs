import test from "node:test";
import assert from "node:assert/strict";
import {
  MAX_VOICE_SECONDS,
  VOICE_SAMPLE_RATE,
  encodePcm16Wav,
  formatRecordingTime,
  resamplePcm,
  speechReady,
  startVoiceCapture,
  voiceSetupHint,
  wavToBase64,
} from "../voice.js";

function readAscii(view, offset, length) {
  let out = "";
  for (let i = 0; i < length; i += 1) out += String.fromCharCode(view.getUint8(offset + i));
  return out;
}

test("formats the recording timer", () => {
  assert.equal(formatRecordingTime(0), "0:00");
  assert.equal(formatRecordingTime(7.9), "0:07");
  assert.equal(formatRecordingTime(75), "1:15");
  assert.equal(formatRecordingTime(-3), "0:00");
  assert.equal(formatRecordingTime("nope"), "0:00");
  assert.equal(MAX_VOICE_SECONDS, 120);
});

test("resamples to 16 kHz and keeps length proportional", () => {
  const input = new Float32Array(48_000);
  for (let i = 0; i < input.length; i += 1) input[i] = 0.5;
  const out = resamplePcm(input, 48_000, VOICE_SAMPLE_RATE);
  assert.equal(out.length, 16_000);
  assert.ok(Math.abs(out[0] - 0.5) < 1e-6);
  assert.equal(resamplePcm(input, VOICE_SAMPLE_RATE).length, input.length);
  assert.equal(resamplePcm(new Float32Array(0), 48_000).length, 0);
});

test("encodes a valid 44-byte-header PCM16 WAV", () => {
  const samples = new Float32Array([0, 0.5, -0.5, 1, -1]);
  const buffer = encodePcm16Wav(samples, VOICE_SAMPLE_RATE);
  const view = new DataView(buffer);
  assert.equal(readAscii(view, 0, 4), "RIFF");
  assert.equal(readAscii(view, 8, 4), "WAVE");
  assert.equal(readAscii(view, 12, 4), "fmt ");
  assert.equal(view.getUint16(20, true), 1); // PCM
  assert.equal(view.getUint16(22, true), 1); // mono
  assert.equal(view.getUint32(24, true), 16_000);
  assert.equal(view.getUint16(34, true), 16); // bits
  assert.equal(readAscii(view, 36, 4), "data");
  assert.equal(view.getUint32(40, true), samples.length * 2);
  assert.equal(view.byteLength, 44 + samples.length * 2);
  assert.equal(view.getInt16(44, true), 0);
  assert.equal(view.getInt16(46, true), Math.floor(0.5 * 0x7fff));
  assert.equal(view.getInt16(48, true), -Math.floor(0.5 * 0x8000));
  // Clamping must not wrap around.
  assert.equal(view.getInt16(50, true), 0x7fff);
  assert.equal(view.getInt16(52, true), -0x8000);
});

test("wavToBase64 decodes back to the exact bytes", () => {
  const buffer = encodePcm16Wav(new Float32Array([0.25, -0.25]), VOICE_SAMPLE_RATE);
  const base64 = wavToBase64(buffer);
  const decoded = Uint8Array.from(Buffer.from(base64, "base64"));
  assert.deepEqual([...decoded], [...new Uint8Array(buffer)]);
});

test("maps setup errors to actionable hints", () => {
  assert.match(voiceSetupHint(new Error("Audio pack is not installed")), /Settings → Voice/);
  assert.match(voiceSetupHint("no runner registered"), /Settings → Voice/);
  assert.match(voiceSetupHint(new Error("Permission denied")), /microphone access/);
  assert.match(voiceSetupHint(new Error("No audio device found")), /No microphone/);
  assert.equal(voiceSetupHint(new Error("something else")), null);
  assert.equal(voiceSetupHint(null), null);
});

test("hostile widths and empty input stay safe", () => {
  const out = encodePcm16Wav(new Float32Array(0));
  assert.equal(out.byteLength, 44);
  assert.equal(resamplePcm(null, 48_000).length, 0);
  assert.equal(formatRecordingTime(Number.POSITIVE_INFINITY), "0:00");
});

test("a pack only serves speech when it is installed and has a runner", () => {
  const stt = { capability: "stt", installed: true, runner_path: "/usr/bin/whisper-cli" };
  assert.equal(speechReady([stt], "stt"), true);
  assert.equal(speechReady([stt], "tts"), false);
  assert.equal(speechReady([{ ...stt, installed: false }], "stt"), false);
  assert.equal(speechReady([{ ...stt, runner_path: null }], "stt"), false);
  assert.equal(speechReady([{ ...stt, capability: "tts" }], "stt"), false);
  assert.equal(speechReady(null, "stt"), false);
  assert.equal(speechReady([], "tts"), false);
});

test("startVoiceCapture lets onLimit stop and keep recorded audio", async () => {
  const prevNavigator = globalThis.navigator;
  const prevWindow = globalThis.window;
  let processor = null;
  let stoppedTracks = 0;

  const fakeTrack = { stop() { stoppedTracks += 1; } };
  const fakeStream = { getTracks: () => [fakeTrack] };
  class FakeAudioContext {
    constructor() {
      this.sampleRate = VOICE_SAMPLE_RATE;
      this.state = "running";
      this.destination = {};
    }
    createMediaStreamSource() {
      return { connect() {}, disconnect() {} };
    }
    createScriptProcessor() {
      processor = { onaudioprocess: null, connect() {}, disconnect() {} };
      return processor;
    }
    close() {
      return Promise.resolve();
    }
  }

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { mediaDevices: { getUserMedia: async () => fakeStream } },
  });
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: { AudioContext: FakeAudioContext },
  });

  try {
    let savedWav = null;
    let limitCalls = 0;
    let controller = null;
    let resolveLimit;
    const hitLimit = new Promise((resolve) => { resolveLimit = resolve; });

    controller = await startVoiceCapture({
      maxSeconds: 0.05,
      onLimit: async () => {
        limitCalls += 1;
        savedWav = await controller.stop();
        resolveLimit();
      },
    });
    processor.onaudioprocess({
      inputBuffer: { getChannelData: () => new Float32Array(256).fill(0.25) },
    });

    await hitLimit;
    assert.equal(limitCalls, 1);
    assert.ok(savedWav && savedWav.byteLength > 44, "expected captured WAV bytes after limit");
    assert.equal(stoppedTracks, 1);
  } finally {
    if (prevNavigator === undefined) delete globalThis.navigator;
    else Object.defineProperty(globalThis, "navigator", { configurable: true, value: prevNavigator });
    if (prevWindow === undefined) delete globalThis.window;
    else Object.defineProperty(globalThis, "window", { configurable: true, value: prevWindow });
  }
});
