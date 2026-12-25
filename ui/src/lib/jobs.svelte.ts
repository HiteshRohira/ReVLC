import { invoke } from "@tauri-apps/api/core";
import { listenHere as listen } from "./events";
import { player, type DiscKind, type TrackInfo } from "./player.svelte";
import { ui } from "./ui.svelte";

// Mirrors src-tauri/src/convert.

export type Container = "mp4" | "mov" | "mkv" | "webm" | "ts" | "ps" | "avi" | "asf" | "ogg" | "flv" | "mp3" | "flac" | "ac3" | "wav";
export type VideoCodec = "h264" | "h265" | "mpeg4" | "mpeg2" | "mpeg1" | "vp8" | "theora" | "wmv" | "dirac";
export type AudioCodec = "aac" | "mp3" | "mp2" | "ac3" | "vorbis" | "opus" | "flac" | "wma" | "pcm";
export type Mode = "off" | "keep" | "encode";

export interface Profile {
  container: Container;
  video: {
    mode: Mode; codec: VideoCodec; bitrate: number; quality: number; width: number; height: number; scale: number; fps: number;
    baseline: boolean; deinterlace: boolean; denoise: boolean; sharpen: boolean; subtitles: boolean;
  };
  audio: { mode: Mode; codec: AudioCodec; bitrate: number; channels: number; rate: number; normalize: boolean };
}

export interface NamedProfile {
  id: string;
  name: string;
  profile: Profile;
}

export interface ContainerInfo {
  id: Container;
  name: string;
  video: VideoCodec[];
  audio: AudioCodec[];
  http: boolean;
  network: boolean;
}

export interface ConvertOptions {
  containers: ContainerInfo[];
  profiles: NamedProfile[];
  saved: NamedProfile[];
  last: string | null;
  folder: string;
}

export type Source = { kind: "media"; uri: string } | { kind: "current" } | { kind: "disc"; disc: DiscKind; path: string; title: number | null };

export interface Inspected {
  length: number;
  tracks: TrackInfo[];
}

export interface Job {
  id: number;
  title: string;
  profile: string;
  state: "queued" | "running" | "done" | "failed" | "cancelled";
  progress: number | null;
  time: number;
  left: number | null;
  output: string | null;
  note: string | null;
  error: string | null;
}

export type StreamMethod = "http" | "rtsp" | "rtp" | "udp";

/** A running stream; mirrors src-tauri/src/stream.rs. */
export interface Stream {
  id: number;
  title: string;
  method: StreamMethod;
  state: "starting" | "running" | "ended" | "failed";
  /** Where others open it, and where this computer does. */
  url: string;
  local: string;
  address: string | null;
  since: number;
  error: string | null;
}

export const VIDEO_CODECS: Record<VideoCodec, string> = {
  h264: "H.264", h265: "H.265 (HEVC)", mpeg4: "MPEG-4", mpeg2: "MPEG-2", mpeg1: "MPEG-1", vp8: "VP8", theora: "Theora", wmv: "WMV", dirac: "Dirac",
};
export const AUDIO_CODECS: Record<AudioCodec, string> = {
  aac: "AAC", mp3: "MP3", mp2: "MPEG audio (MP2)", ac3: "AC-3 (Dolby Digital)", vorbis: "Vorbis", opus: "Opus", flac: "FLAC (lossless)", wma: "WMA", pcm: "PCM (uncompressed)",
};
/** Formats that can hold several audio tracks. */
export const MANY_AUDIO: Container[] = ["mp4", "mov", "mkv", "ts"];

/** What ReVLC does besides playing: conversions and streams, in every window, and this window's recording. */
class Jobs {
  list = $state<Job[]>([]);
  streams = $state<Stream[]>([]);
  /** Whether what's playing is being recorded, and since when in Unix ms: `null` until it begins. */
  recording = $state<{ on: boolean; since: number | null }>({ on: false, since: null });
  readonly streaming = $derived(this.streams.filter((s) => s.state === "starting" || s.state === "running"));
  /** Files dropped on the window while the Convert dialog is open. */
  dropped = $state<string[]>([]);

  readonly running = $derived(this.list.find((j) => j.state === "running") ?? null);
  readonly waiting = $derived(this.list.filter((j) => j.state === "queued").length);
  readonly finished = $derived(this.list.filter((j) => j.state !== "running" && j.state !== "queued"));
  /** Finished jobs already looked at, which need no more attention. */
  seen = $state<number[]>([]);
  readonly unseen = $derived(this.finished.filter((j) => j.state !== "cancelled" && !this.seen.includes(j.id)));

  /** Follows it all. Returns what stops that when the window goes. */
  async start() {
    invoke<Job[]>("convert_jobs").then((list) => (this.list = list ?? [])).catch(() => {});
    invoke<Stream[]>("stream_list").then((list) => (this.streams = list ?? [])).catch(() => {});
    const offs = await Promise.all([this.#jobs(), this.#streams(), listen<typeof this.recording>("record://state", (e) => (this.recording = e.payload))]);
    return () => offs.forEach((off) => off());
  }

  /** Starts or ends recording what's playing. */
  record() {
    if (!player.active) return player.notify("info", "Play something to record it");
    invoke("record_toggle").catch((e) => player.notify("error", String(e)));
  }

  #streams() {
    return listen<Stream[]>("stream://changed", ({ payload }) => {
      for (const s of payload) {
        const was = this.streams.find((o) => o.id === s.id)?.state;
        // The dialog that starts one says itself why it couldn't.
        if (!was || was === s.state || (was === "starting" && ui.dialog === "stream")) continue;
        // One that ends while starting was cancelled.
        if (s.state === "ended" && was === "running") player.notify("info", `Stream ended: ${s.title}`);
        else if (s.state === "failed") player.notify("error", `The stream of ${s.title} stopped: ${s.error}`);
      }
      this.streams = payload;
    });
  }

  #jobs() {
    return listen<Job[]>("convert://jobs", ({ payload }) => {
      const before = new Map(this.list.map((j) => [j.id, j.state]));
      this.list = payload;
      for (const job of payload) {
        const was = before.get(job.id);
        if (!was || was === job.state) continue;
        if (job.state === "done") player.notify("info", `Converted: ${job.output?.split(/[\\/]/).pop()}`);
        else if (job.state === "failed") player.notify("error", `Couldn't convert ${job.title}: ${job.error}`);
      }
    });
  }

  look() {
    this.seen = this.finished.map((j) => j.id);
  }
}

export const jobs = new Jobs();

/** "about 3 min left", rounded so it doesn't flicker. */
export function timeLeft(ms: number) {
  const s = Math.max(1, Math.round(ms / 1000));
  if (s < 60) return `${s < 10 ? s : Math.round(s / 5) * 5} s left`;
  const min = Math.round(s / 60);
  return min < 60 ? `${min} min left` : `${Math.floor(min / 60)} h ${min % 60} min left`;
}
