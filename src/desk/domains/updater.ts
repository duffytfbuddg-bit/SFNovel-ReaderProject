import { invoke, isTauri } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ref } from "vue";
import { nativeErrorMessage } from "../../utils/native";
import type { Notify } from "../../composables/useToast";

export type UpdateStatus = "idle" | "checking" | "available" | "error";

export type UpdateInfo = {
  currentVersion: string;
  version: string;
  notes?: string;
  releaseUrl: string;
};

const RELEASES_URL =
  "https://github.com/duffytfbuddg-bit/SFNovel-ReaderProject/releases";

type UpdaterDeskOptions = {
  notify: Notify;
  /** 由设置页触发检查时先收起设置弹窗。 */
  closeSettings: () => void;
};

export function createUpdaterDesk({ notify, closeSettings }: UpdaterDeskOptions) {
  const currentVersion = ref("Unknown");
  const status = ref<UpdateStatus>("idle");
  const info = ref<UpdateInfo>();
  const error = ref("");
  const modalOpen = ref(false);

  async function loadCurrentVersion() {
    if (!isTauri()) return;
    try {
      currentVersion.value = await invoke<string>("app_runtime_version");
    } catch {
      currentVersion.value = "Unknown";
    }
  }

  async function checkForUpdate(manual = true) {
    if (!isTauri()) {
      if (manual) await openReleases();
      return;
    }
    if (status.value === "checking") return;
    error.value = "";
    info.value = undefined;
    status.value = "checking";
    if (manual) modalOpen.value = true;
    try {
      const found = await invoke<UpdateInfo | null>("check_update");
      info.value = found ?? undefined;
      if (found) {
        status.value = "available";
        modalOpen.value = true;
      } else {
        status.value = "idle";
        if (manual) {
          modalOpen.value = false;
          notify("You are on the latest version");
        }
      }
    } catch (cause) {
      nativeErrorMessage(cause, "Update check failed");
      status.value = "error";
      error.value = "Could not fetch update info. Check GitHub for the latest version.";
      if (manual) modalOpen.value = true;
    }
  }

  async function openReleases() {
    try {
      await openUrl(info.value?.releaseUrl ?? RELEASES_URL);
    } catch (cause) {
      notify(nativeErrorMessage(cause, "Failed to open GitHub"), "error");
    }
  }

  function showUpdate() {
    modalOpen.value = true;
  }

  function closeModal() {
    modalOpen.value = false;
  }

  /** 设置页的「检查更新」：先关闭设置，再按用户主动触发的方式检查。 */
  function checkFromSettings() {
    closeSettings();
    void checkForUpdate(true);
  }

  return {
    currentVersion,
    status,
    info,
    error,
    modalOpen,
    loadCurrentVersion,
    checkForUpdate,
    openReleases,
    showUpdate,
    closeModal,
    checkFromSettings,
  };
}

/** 该域对外暴露的完整上下文；页面只应通过 `useUpdater` 取用。 */
export type UpdaterDesk = ReturnType<typeof createUpdaterDesk>;
