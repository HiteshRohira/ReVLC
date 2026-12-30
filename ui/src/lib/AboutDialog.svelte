<script lang="ts">
  import { getVersion } from "@tauri-apps/api/app";
  import { invoke } from "@tauri-apps/api/core";
  import { ExternalLink, FileText } from "@lucide/svelte";
  import Dialog from "./Dialog.svelte";
  import icon from "../../../assets/icon/favicon.svg";

  // The About box on Windows and Linux. macOS has its own, in the app menu.
  let version = $state("");
  getVersion().then((v) => (version = v));

  const open = (id: "github" | "licenses") => invoke("app_menu_item", { id }).catch(() => {});
</script>

<Dialog title="About ReVLC" closeLabel="Close">
  <div class="app">
    <img src={icon} alt="" />
    <div>
      <div class="name">ReVLC</div>
      <div class="version">Version {version}</div>
    </div>
  </div>
  <p>A media player built on libVLC. Free software under the GNU General Public License, version 3 or later.</p>
  <div class="links">
    <button type="button" class="btn" onclick={() => open("github")}><ExternalLink size={14} />ReVLC on GitHub</button>
    <button type="button" class="btn" onclick={() => open("licenses")}><FileText size={14} />Third-party licences</button>
  </div>
  <p class="small">“VLC” is a trademark of VideoLAN. ReVLC is an independent project and is not affiliated with or endorsed by VideoLAN.</p>
</Dialog>

<style>
  .app {
    display: flex;
    align-items: center;
    gap: 16px;
    margin-top: 12px;
  }
  img {
    width: 64px;
    height: 64px;
  }
  .name {
    font-size: 20px;
    font-weight: 700;
  }
  .version {
    margin-top: 2px;
    font-size: 13px;
    color: var(--muted);
    user-select: text;
    -webkit-user-select: text;
  }
  p {
    margin: 16px 0 0;
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
  }
  .small {
    font-size: 12px;
  }
  .links {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 14px;
  }
</style>
