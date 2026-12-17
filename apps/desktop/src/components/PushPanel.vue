<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { t } from "../i18n";
import { backend, type PushMessage, type PushState } from "../workspace";

const props = defineProps<{ root: string; collection: string }>();
const emit = defineEmits<{ close: [] }>();

const state = ref<PushState | null>(null);
const vapid = ref("");
const busy = ref("");
const problem = ref("");
const note = ref("");
const copied = ref("");
const openAt = ref<number | null>(null);
const confirmForget = ref(false);
let unlisten: (() => void) | null = null;

const available = computed(() => !!backend.pushSubscribe);
const subscriptionText = computed(() => (state.value?.subscription ? JSON.stringify(state.value.subscription, null, 2) : ""));
/** Newest first. */
const messages = computed(() => [...(state.value?.messages ?? [])].reverse());

async function load() {
  if (!backend.pushState) return;
  try {
    state.value = await backend.pushState(props.root);
    if (state.value.subscription && !state.value.listening) await backend.pushListen?.(props.root);
  } catch (e) {
    problem.value = String(e);
  }
}

onMounted(async () => {
  unlisten =
    (await backend.onPush?.((event) => {
      if (event.root !== props.root || !state.value) return;
      if (event.message) state.value.messages = [...state.value.messages, event.message];
      state.value.listening = event.listening;
      problem.value = event.problem ?? (event.message ? "" : problem.value);
    })) ?? null;
  await load();
});
onUnmounted(() => unlisten?.());

async function run(label: string, work: () => Promise<void>) {
  busy.value = label;
  problem.value = "";
  note.value = "";
  try {
    await work();
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = "";
}

const subscribe = () =>
  run("subscribe", async () => {
    state.value = await backend.pushSubscribe!(props.root, vapid.value.trim() || null);
    confirmForget.value = false;
  });

const sendTest = () =>
  run("test", async () => {
    const payload = JSON.stringify({ title: t("Test push from Pulpo"), body: new Date().toLocaleTimeString(), data: { from: "pulpo" } });
    await backend.pushSendTest!(props.root, payload);
    note.value = t("Sent: it should appear below in a few seconds.");
  });

function forget() {
  if (!confirmForget.value) {
    confirmForget.value = true;
    return;
  }
  void run("forget", async () => {
    await backend.pushForget!(props.root);
    confirmForget.value = false;
    await load();
  });
}

const clear = () =>
  run("clear", async () => {
    await backend.pushClear!(props.root);
    if (state.value) state.value.messages = [];
  });

async function copy(id: string, text: string) {
  try {
    await navigator.clipboard.writeText(text);
    copied.value = id;
    setTimeout(() => (copied.value = copied.value === id ? "" : copied.value), 1500);
  } catch {
    problem.value = t("Could not copy");
  }
}

const time = (m: PushMessage) => new Date(m.receivedAt).toLocaleTimeString();
const pretty = (value: unknown) => (typeof value === "string" ? value : JSON.stringify(value, null, 2));
</script>

<template>
  <div class="backdrop" @click.self="emit('close')" @keydown.esc="emit('close')">
    <section class="card push" role="dialog" :aria-label="$t('Push notifications')">
      <header>
        <div>
          <h2>{{ $t("Push notifications") }}</h2>
          <p class="muted small">
            {{ $t("Pulpo subscribes like a browser does and shows each push your backend sends, decrypted: no phone or browser needed. The subscription's keys stay in this computer's keychain.") }}
          </p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <p v-if="!available" class="note">{{ $t("Receiving push notifications runs in the desktop app.") }}</p>

      <template v-else-if="state">
        <h3>{{ $t("Web Push") }} <span class="muted small">· {{ collection }}</span></h3>
        <template v-if="!state.subscription">
          <p class="muted small">{{ $t("Creates a subscription in Mozilla's push service (the one Firefox uses). Give it to your backend as it would get a browser's.") }}</p>
          <div class="row">
            <label class="grow">
              {{ $t("Your backend's public VAPID key (optional)") }}
              <input v-model="vapid" spellcheck="false" placeholder="BEl62iUYgUivxIkv69yViEuiBIa-Ib9-SkvMeAtA3LFgDzkrxZJjSgSnfckjBJuBkr3qBUYIHBQFLXYp5Nksh8U" />
            </label>
            <button class="primary" :disabled="!!busy" @click="subscribe">{{ busy === "subscribe" ? $t("Subscribing…") : $t("Subscribe") }}</button>
          </div>
        </template>
        <template v-else>
          <div class="row">
            <span class="dot" :class="{ on: state.listening }"></span>
            <span class="small">{{ state.listening ? $t("Listening") : $t("Not listening") }}</span>
            <span v-if="state.vapidKey" class="muted small" :title="state.vapidKey">· {{ $t("tied to a VAPID key") }}</span>
            <span class="grow"></span>
            <button class="ghost small" :disabled="!!busy" @click="sendTest">{{ busy === "test" ? $t("Sending…") : $t("Send a test push") }}</button>
            <button class="ghost small" :class="{ danger: confirmForget }" :disabled="!!busy" @click="forget">
              {{ confirmForget ? $t("Click again to forget it") : $t("Forget this subscription") }}
            </button>
          </div>
          <div class="sub">
            <div class="sub-head">
              <span class="small">{{ $t("Subscription for your backend") }}</span>
              <button class="ghost small" @click="copy('sub', subscriptionText)">{{ copied === "sub" ? $t("Copied") : $t("Copy") }}</button>
              <button class="ghost small" @click="copy('endpoint', String(state.subscription.endpoint))">{{ copied === "endpoint" ? $t("Copied") : $t("Copy the endpoint") }}</button>
            </div>
            <pre>{{ subscriptionText }}</pre>
          </div>
        </template>

        <p v-if="problem" class="warn">{{ problem }}</p>
        <p v-if="note" class="muted small">{{ note }}</p>

        <div v-if="state.subscription" class="list-head">
          <h3>{{ $t("Received") }} <span class="muted small">({{ messages.length }})</span></h3>
          <button v-if="messages.length" class="ghost small" @click="clear">{{ $t("Clear") }}</button>
        </div>
        <p v-if="state.subscription && !messages.length" class="muted small">{{ $t("Nothing yet. Pushes arrive here while Pulpo is open, also with this panel closed.") }}</p>
        <ul class="messages">
          <li v-for="m in messages" :key="m.receivedAt + m.text" :class="{ open: openAt === m.receivedAt }">
            <button class="msg" @click="openAt = openAt === m.receivedAt ? null : m.receivedAt">
              <span class="muted small">{{ time(m) }}</span>
              <strong>{{ m.title || (m.text.startsWith("⚠") ? m.text : $t("(no title)")) }}</strong>
              <span class="muted">{{ m.body }}</span>
            </button>
            <div v-if="openAt === m.receivedAt" class="detail">
              <div class="sub-head">
                <span class="small">data</span>
                <button class="ghost small" @click="copy(`d${m.receivedAt}`, m.text)">{{ copied === `d${m.receivedAt}` ? $t("Copied") : $t("Copy the payload") }}</button>
              </div>
              <pre>{{ pretty(m.data) }}</pre>
            </div>
          </li>
        </ul>
      </template>
    </section>
  </div>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.45);
  display: flex;
  align-items: flex-start;
  justify-content: center;
  padding: 40px 16px;
  z-index: 50;
}
.push {
  width: min(820px, 100%);
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 18px 20px;
  max-height: calc(100vh - 80px);
  overflow: auto;
}
header {
  display: flex;
  justify-content: space-between;
  gap: 12px;
}
h2 {
  margin: 0 0 4px;
}
h3 {
  margin: 6px 0 0;
  font-size: 14px;
}
.row {
  display: flex;
  align-items: flex-end;
  gap: 8px;
  flex-wrap: wrap;
}
.row:has(.dot) {
  align-items: center;
}
label {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 12.5px;
}
.grow {
  flex: 1;
}
.dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--muted, #888);
}
.dot.on {
  background: #3fb950;
  box-shadow: 0 0 0 3px color-mix(in srgb, #3fb950 25%, transparent);
}
.sub,
.detail {
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 8px 10px;
}
.sub-head,
.list-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.sub-head span {
  flex: 1;
}
.list-head h3 {
  flex: 1;
}
pre {
  margin: 6px 0 0;
  font-size: 12px;
  white-space: pre-wrap;
  word-break: break-all;
  max-height: 220px;
  overflow: auto;
}
.messages {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.msg {
  width: 100%;
  display: flex;
  gap: 10px;
  align-items: baseline;
  text-align: left;
  background: none;
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 8px 10px;
  color: inherit;
  cursor: pointer;
}
.msg span:last-child {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.open .msg {
  border-color: var(--accent);
}
.detail {
  margin-top: 4px;
}
.warn {
  color: var(--danger, #e5534b);
  margin: 0;
}
.danger {
  color: var(--danger, #e5534b);
}
.small {
  font-size: 12px;
}
</style>
