// Short notification sounds, synthesized with Web Audio (no sound files).

let ctx: AudioContext | null = null;
let volume = 0.5;
let enabled = true;

export function configureSounds(on: boolean, vol: number) {
  enabled = on;
  volume = Math.max(0, Math.min(1, vol));
}

/** Plays notes one after another, each with a soft attack and release. */
function notes(freqs: number[], length = 0.09, type: OscillatorType = "sine") {
  if (!enabled || volume === 0) return;
  try {
    ctx ??= new AudioContext();
    let t = ctx.currentTime + 0.01;
    for (const freq of freqs) {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = type;
      osc.frequency.value = freq;
      gain.gain.setValueAtTime(0, t);
      gain.gain.linearRampToValueAtTime(0.25 * volume, t + 0.01);
      gain.gain.exponentialRampToValueAtTime(0.0001, t + length);
      osc.connect(gain).connect(ctx.destination);
      osc.start(t);
      osc.stop(t + length + 0.02);
      t += length * 0.8;
    }
  } catch {
    // No audio output available; sounds are optional.
  }
}

export const sounds = {
  join: () => notes([660, 880]),
  leave: () => notes([880, 587]),
  message: () => notes([1320], 0.06, "triangle"),
  micOff: () => notes([520, 390], 0.06, "triangle"),
  micOn: () => notes([390, 520], 0.06, "triangle"),
  connectionLost: () => notes([440, 330, 247], 0.12),
  connected: () => notes([523, 659, 784], 0.08),
  poke: () => notes([988, 1319, 988, 1319], 0.07, "square"),
  mention: () => notes([784, 1047, 1319], 0.08, "triangle"),
};

export type SoundName = keyof typeof sounds;
