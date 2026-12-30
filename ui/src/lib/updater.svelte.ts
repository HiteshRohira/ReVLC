import { invoke } from "@tauri-apps/api/core";
import { listenHere as listen } from "./events";
import { player } from "./player.svelte";
import { ui } from "./ui.svelte";

type Status = "idle" | "checking" | "available" | "downloading" | "ready" | "error";

/** Mirrors `UpdateState` in src-tauri/src/updater.rs, which does the work. */
interface UpdateState {
  status: Status;
  version: string;
  /** Whether any of a download has come in; it's still connecting until then. */
  receiving: boolean;
  progress: number | null;
  byUser: boolean;
}

/** What the sidebar button says when it has something to say. */
export interface UpdatePill {
  label: string;
  /** What a click does, or how far it is. */
  action: string;
  tone: "good" | "new" | "warn";
}

/** How long the answer to a check the user asked for stays. */
const ANSWER_MS = 6000;

class Updater {
  state = $state<UpdateState>({ status: "idle", version: "", receiving: false, progress: null, byUser: false });
  /** Set for a while after a check or an update the user asked for: how it went. */
  answer = $state<"ok" | "failed" | null>(null);
  #answerTimer: ReturnType<typeof setTimeout> | undefined;

  /** How far a download is, when that's known. */
  #percent = $derived(this.state.progress === null ? "" : `${Math.floor(this.state.progress * 100)}%`);

  /** Null while the round button alone does. */
  pill = $derived.by((): UpdatePill | null => {
    const failed = this.answer === "failed";
    switch (this.state.status) {
      case "idle":
        return this.answer === "ok" ? { label: "Up to date", action: "", tone: "good" } : null;
      case "error":
        return failed ? { label: "Couldn't check", action: "Retry", tone: "warn" } : null;
      case "available":
        return failed ? { label: "Update failed", action: "Retry", tone: "warn" } : { label: "Update available", action: "Get", tone: "new" };
      case "downloading":
        // One in the background only shows its ring.
        return this.state.byUser || this.answer ? { label: this.state.receiving ? "Downloading" : "Connecting…", action: this.#percent, tone: "new" } : null;
      case "ready":
        return { label: "Update ready", action: "Restart", tone: "good" };
      default:
        return null;
    }
  });

  /** What the sidebar button does on click, in full. */
  tip = $derived.by(() => {
    const { status, version, receiving, progress } = this.state;
    switch (status) {
      case "checking":
        return "Checking for updates…";
      case "available":
        return this.answer === "failed" ? "Couldn't install the update. Click to try again." : `Update to ReVLC ${version}`;
      case "downloading":
        if (!receiving) return `Connecting to download ReVLC ${version}…`;
        return `Downloading ReVLC ${version}${progress === null ? "…" : ` (${this.#percent})`}`;
      case "ready":
        return `Restart to update to ReVLC ${version}`;
      case "error":
        return "Couldn't check for updates. Click to try again.";
      default:
        return "Check for updates";
    }
  });

  async start() {
    await listen<UpdateState>("update://state", (e) => (this.state = e.payload));
    await listen<{ error: boolean; text: string }>("update://answer", (e) => this.#answered(e.payload));
    this.state = await invoke<UpdateState>("update_state");
  }

  /** The button answers in the sidebar; while that isn't on show, a notice does. */
  #answered({ error, text }: { error: boolean; text: string }) {
    if (player.showing || ui.mini) {
      const label = { ready: "Restart", available: error ? "Retry" : "Download" }[this.state.status as string];
      player.notify(error ? "error" : "info", text, label && !ui.mini ? { label, run: this.act } : undefined);
      return;
    }
    this.answer = error ? "failed" : "ok";
    clearTimeout(this.#answerTimer);
    this.#answerTimer = setTimeout(() => (this.answer = null), ANSWER_MS);
  }

  act = () => {
    const { status } = this.state;
    if (status === "checking" || status === "downloading") return;
    this.answer = null;
    if (status === "available") invoke("update_install");
    else if (status === "ready") invoke("update_restart");
    else invoke("update_check");
  };
}

export const updater = new Updater();
