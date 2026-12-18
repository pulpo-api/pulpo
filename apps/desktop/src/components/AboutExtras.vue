<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { bugReportUrl, DISCUSSIONS_URL, PRICING_URL } from "../about";
import { t } from "../i18n";
import { backend, type LicenseState } from "../workspace";
import type UpdateNotice from "./UpdateNotice.vue";

/** In the About dialog: updates, help (bug report, questions) and the company licence. */
const props = defineProps<{
  version: string;
  os?: string;
  arch?: string;
  updates: InstanceType<typeof UpdateNotice> | null;
}>();
const emit = defineEmits<{ open: [url: string]; license: [state: LicenseState] }>();

/** The engine's licence messages, in the person's language. */
function licenseError(e: unknown): string {
  const text = String(e);
  const known: Record<string, string> = {
    "This is not a Pulpo licence key: it starts with PULPO1-": t("This is not a Pulpo licence key: it starts with PULPO1-"),
    "The licence key is cut: copy all of it": t("The licence key is cut: copy all of it"),
    "This licence key was not issued by Pulpo or was changed": t("This licence key was not issued by Pulpo or was changed"),
  };
  return known[text] ?? text;
}

const state = ref<LicenseState | null>(null);
const adding = ref(false);
const key = ref("");
const problem = ref("");
const confirmRemove = ref(false);

const updateText = computed(() => {
  const u = props.updates;
  if (!u) return "";
  switch (u.phase) {
    case "checking":
      return t("Checking…");
    case "latest":
      return t("You have the newest version");
    case "available":
      return t("Pulpo {0} is available", { 0: u.found?.version ?? "" });
    case "error":
      return u.problem;
    default:
      return "";
  }
});

async function loadLicense() {
  if (!backend.licenseState) return;
  try {
    state.value = await backend.licenseState();
    emit("license", state.value);
  } catch (e) {
    problem.value = String(e);
  }
}

async function add() {
  if (!backend.licenseAdd || !key.value.trim()) return;
  problem.value = "";
  try {
    const license = await backend.licenseAdd(key.value);
    state.value = { license, problem: null };
    emit("license", state.value);
    adding.value = false;
    key.value = "";
  } catch (e) {
    problem.value = licenseError(e);
  }
}

async function remove() {
  if (!confirmRemove.value) {
    confirmRemove.value = true;
    setTimeout(() => (confirmRemove.value = false), 3000);
    return;
  }
  confirmRemove.value = false;
  try {
    await backend.licenseRemove?.();
    state.value = { license: null, problem: null };
    emit("license", state.value);
  } catch (e) {
    problem.value = String(e);
  }
}

onMounted(loadLicense);
</script>

<template>
  <div class="extras">
    <p class="muted small">
      {{ $t("Found a bug or missing something?") }}
      <button class="link" @click="emit('open', bugReportUrl(version, os, arch))">{{ $t("Report a bug") }}</button>
      ·
      <button class="link" @click="emit('open', DISCUSSIONS_URL)">{{ $t("Ask a question") }}</button>
    </p>
    <p class="muted small fine">{{ $t("The report opens on GitHub with the version and the system filled in, nothing else.") }}</p>

    <div v-if="updates?.available" class="row small">
      <button :disabled="updates.phase === 'checking' || updates.phase === 'installing'" @click="updates.check(false)">
        {{ $t("Check for updates") }}
      </button>
      <button v-if="updates.phase === 'available'" class="link" @click="updates.show()">{{ $t("Install") }}</button>
      <span class="muted" role="status">{{ updateText }}</span>
    </div>
    <label v-if="updates?.available" class="check small">
      <input type="checkbox" :checked="updates.auto" @change="updates.setAuto(($event.target as HTMLInputElement).checked)" />
      {{ $t("Look for updates when Pulpo starts") }}
    </label>

    <div v-if="backend.licenseState" class="license small">
      <template v-if="state?.license">
        <p>
          <strong>{{ $t("Licensed to {0}", { 0: state.license.company }) }}</strong>
          <span class="muted"> · {{ $t("{0} seats", { 0: state.license.seats }) }}</span>
        </p>
        <p class="muted">
          <template v-if="state.license.expired">
            {{ $t("Expired on {0}: Pulpo keeps working.", { 0: state.license.expires }) }}
            <button class="link" @click="emit('open', PRICING_URL)">{{ $t("Renew") }}</button>
          </template>
          <template v-else>{{ $t("Valid until {0}", { 0: state.license.expires }) }}</template>
          <template v-if="state.license.prioritySupport"> · {{ $t("priority support") }}</template>
          · {{ state.license.id }}
        </p>
        <button class="link-plain muted" @click="remove">{{ confirmRemove ? $t("Click again to remove") : $t("Remove licence") }}</button>
      </template>
      <template v-else>
        <p class="muted">
          {{ $t("Free for everyone. Using Pulpo at a company?") }}
          <button class="link" @click="emit('open', PRICING_URL)">{{ $t("Get a company licence") }}</button>
          <template v-if="!adding">
            · <button class="link" @click="adding = true">{{ $t("I have a key") }}</button>
          </template>
        </p>
        <p v-if="state?.problem" class="error">{{ $t("The saved licence is not valid: {0}", { 0: licenseError(state.problem) }) }}</p>
        <div v-if="adding" class="add">
          <textarea v-model="key" rows="3" spellcheck="false" placeholder="PULPO1-…" :aria-label="$t('Licence key')"></textarea>
          <div class="row">
            <button @click="adding = false; key = ''; problem = ''">{{ $t("Cancel") }}</button>
            <button class="primary" :disabled="!key.trim()" @click="add">{{ $t("Add licence") }}</button>
          </div>
        </div>
      </template>
      <p v-if="problem" class="error">{{ problem }}</p>
    </div>
  </div>
</template>

<style scoped>
.extras {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-top: 6px;
}
.extras p {
  margin: 0;
}
.fine {
  font-size: 11px;
}
.row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.add .row {
  justify-content: flex-end;
  margin-top: 6px;
}
.check {
  display: flex;
  align-items: center;
  gap: 6px;
}
.license {
  border-top: 1px solid var(--border);
  padding-top: 8px;
  margin-top: 4px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.license > .link-plain {
  align-self: flex-start;
  font-size: 12px;
  background: none;
  border: none;
  padding: 0;
  cursor: pointer;
  color: var(--muted);
}
.license > .link-plain:hover {
  color: var(--accent);
}
textarea {
  width: 100%;
  font-family: var(--mono);
  font-size: 11px;
  resize: vertical;
}
.link {
  background: none;
  border: none;
  padding: 0;
  font: inherit;
  cursor: pointer;
  color: var(--accent);
}
.error {
  color: var(--m-delete);
}
</style>
