<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { t } from "../i18n";
import { backend, type UpdateInfo } from "../workspace";

/** Off: Pulpo does not look for updates when it starts (About still can). */
const AUTO_KEY = "pulpo.updates.auto";
/** A version the person chose to skip: the start check does not show it again. */
const SKIP_KEY = "pulpo.updates.skip";

type Phase = "idle" | "checking" | "latest" | "available" | "installing" | "error";

const phase = ref<Phase>("idle");
const found = ref<UpdateInfo | null>(null);
const problem = ref("");
const progress = ref<{ downloaded: number; total: number | null } | null>(null);
/** The banner: shown when an update is found, until it is installed or put off. */
const open = ref(false);
const auto = ref(localStorage.getItem(AUTO_KEY) !== "off");
let stopProgress: (() => void) | null = null;
let timer: ReturnType<typeof setTimeout> | undefined;

const percent = computed(() => {
  const p = progress.value;
  if (!p || !p.total) return null;
  return Math.min(100, Math.round((p.downloaded / p.total) * 100));
});

/** Looks for a newer version; `quiet` (at start) shows nothing unless one is found. */
async function check(quiet = false) {
  if (!backend.updateCheck || phase.value === "checking" || phase.value === "installing") return;
  phase.value = "checking";
  problem.value = "";
  try {
    found.value = await backend.updateCheck();
    if (!found.value) {
      phase.value = "latest";
      return;
    }
    phase.value = "available";
    open.value = !quiet || localStorage.getItem(SKIP_KEY) !== found.value.version;
  } catch (e) {
    phase.value = quiet ? "idle" : "error";
    // No published release yet: GitHub answers 404 for latest.json.
    problem.value = /valid release JSON/i.test(String(e)) ? t("No version has been published yet") : String(e);
  }
}

async function install() {
  if (!backend.updateInstall) return;
  phase.value = "installing";
  progress.value = null;
  problem.value = "";
  try {
    await backend.updateInstall();
  } catch (e) {
    phase.value = "error";
    problem.value = String(e);
  }
}

/** Puts it off; "skip" does not show this version again at start. */
function later(skip: boolean) {
  if (skip && found.value) localStorage.setItem(SKIP_KEY, found.value.version);
  open.value = false;
}

function setAuto(on: boolean) {
  auto.value = on;
  localStorage.setItem(AUTO_KEY, on ? "on" : "off");
}

onMounted(async () => {
  if (!backend.updateCheck) return;
  stopProgress = (await backend.onUpdateProgress?.((p) => (progress.value = p))) ?? null;
  // Not in `tauri dev`: it is not an installed version.
  if (auto.value && !import.meta.env.DEV) timer = setTimeout(() => void check(true), 5000);
});
onUnmounted(() => {
  clearTimeout(timer);
  stopProgress?.();
});

defineExpose({
  check,
  phase,
  found,
  problem,
  auto,
  setAuto,
  show: () => (open.value = true),
  /** Only the desktop app updates itself. */
  get available() {
    return !!backend.updateCheck;
  },
});
</script>

<template>
  <div v-if="open && found" class="update card" role="status" :aria-label="$t('Update')">
    <p>
      <strong>{{ $t("Pulpo {0} is available", { 0: found.version }) }}</strong>
      <span class="muted small"> · {{ $t("you have {0}", { 0: found.current }) }}</span>
    </p>
    <details v-if="found.notes">
      <summary class="small">{{ $t("What's new") }}</summary>
      <pre class="notes">{{ found.notes }}</pre>
    </details>
    <p v-if="phase === 'installing'" class="small muted">
      {{ percent === null ? $t("Downloading…") : $t("Downloading… {0}%", { 0: percent }) }}
    </p>
    <p v-if="phase === 'error'" class="small error">{{ problem }}</p>
    <div class="update-actions">
      <button class="link-plain small" :disabled="phase === 'installing'" @click="later(true)">{{ $t("Skip this version") }}</button>
      <button :disabled="phase === 'installing'" @click="later(false)">{{ $t("Later") }}</button>
      <button class="primary" :disabled="phase === 'installing'" @click="install">{{ $t("Install and restart") }}</button>
    </div>
  </div>
</template>

<style scoped>
.update {
  position: fixed;
  left: 16px;
  bottom: 16px;
  z-index: 12;
  max-width: min(420px, calc(100vw - 32px));
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 13px;
}
.update p {
  margin: 0;
}
.notes {
  white-space: pre-wrap;
  max-height: 180px;
  overflow: auto;
  font-size: 12px;
  margin: 6px 0 0;
}
.update-actions {
  display: flex;
  justify-content: flex-end;
  align-items: center;
  gap: 8px;
}
.update-actions .link-plain {
  margin-right: auto;
  background: none;
  border: none;
  padding: 0;
  cursor: pointer;
  color: var(--muted);
}
.update-actions .link-plain:hover {
  color: var(--accent);
}
.error {
  color: var(--m-delete);
}
</style>
