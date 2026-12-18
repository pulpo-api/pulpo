<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { t } from "../i18n";
import { backend, type PushMessage, type PushState } from "../workspace";

const props = defineProps<{ root: string; collection: string; environmentId: string; environmentName: string }>();

const NO_FIREBASE = "the environment has no Firebase config: add a firebaseConfig variable (the JSON of the Firebase console) or ";
/** The engine's Firebase messages, in the person's language. */
const firebaseProblemText = computed(() => {
  const p = state.value?.firebaseProblem ?? "";
  if (p.startsWith("choose an environment")) return t("Choose an environment: each one points to its Firebase project");
  if (p.startsWith(NO_FIREBASE)) {
    return t("The environment has no Firebase config: add a firebaseConfig variable (the JSON of the Firebase console) or {0}", { 0: p.slice(NO_FIREBASE.length) });
  }
  return p;
});
const emit = defineEmits<{ close: [] }>();

const state = ref<PushState | null>(null);
const vapid = ref("");
const busy = ref("");
const problem = ref("");
const note = ref("");
const copied = ref("");
const openAt = ref<number | null>(null);
/** Which forget button was clicked once: "web" or "fcm". */
const confirmForget = ref("");
let unlisten: (() => void) | null = null;

const available = computed(() => !!backend.pushSubscribe);
const subscriptionText = computed(() => (state.value?.subscription ? JSON.stringify(state.value.subscription, null, 2) : ""));
/** Newest first. */
const messages = computed(() => [...(state.value?.messages ?? [])].reverse());

async function load() {
  if (!backend.pushState) return;
  try {
    state.value = await backend.pushState(props.root, props.environmentId);
    if ((state.value.subscription && !state.value.listening) || (state.value.fcm && !state.value.fcm.listening)) {
      await backend.pushListen?.(props.root, props.environmentId);
    }
  } catch (e) {
    problem.value = String(e);
  }
}

onMounted(async () => {
  unlisten =
    (await backend.onPush?.((event) => {
      if (event.root !== props.root || !state.value) return;
      if (event.message) state.value.messages = [...state.value.messages, event.message];
      if (event.source === "fcm" && state.value.fcm) state.value.fcm.listening = event.listening;
      else if (event.source === "webpush") state.value.listening = event.listening;
      problem.value = event.problem ?? (event.message ? "" : problem.value);
    })) ?? null;
  await load();
});
onUnmounted(() => unlisten?.());
watch(() => props.environmentId, load);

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
    state.value = await backend.pushSubscribe!(props.root, props.environmentId, vapid.value.trim() || null);
    confirmForget.value = "";
  });

const registerFcm = () =>
  run("fcm", async () => {
    state.value = await backend.pushFcmRegister!(props.root, props.environmentId);
    confirmForget.value = "";
  });

const sendTest = () =>
  run("test", async () => {
    const payload = JSON.stringify({ title: t("Test push from Pulpo"), body: new Date().toLocaleTimeString(), data: { from: "pulpo" } });
    await backend.pushSendTest!(props.root, payload);
    note.value = t("Sent: it should appear below in a few seconds.");
  });

function forget(which: "web" | "fcm") {
  if (confirmForget.value !== which) {
    confirmForget.value = which;
    return;
  }
  void run("forget", async () => {
    await backend.pushForget!(props.root, which === "fcm" ? props.environmentId : null);
    confirmForget.value = "";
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
            <button class="ghost small" :class="{ danger: confirmForget === 'web' }" :disabled="!!busy" @click="forget('web')">
              {{ confirmForget === "web" ? $t("Click again to forget it") : $t("Forget this subscription") }}
            </button>
          </div>
          <div class="sub">
            <div class="sub-head">
              <span class="small">{{ $t("Subscription for your backend") }}</span>
              <button class="ghost small" @click="copy('sub', subscriptionText)">{{ copied === "sub" ? $t("Copied") : $t("Copy") }}</button>
              <button class="ghost small" @click="copy('endpoint', String(state.subscription.endpoint))">{{ copied === "endpoint" ? $t("Copied") : $t("Copy the endpoint") }}</button>
            </div>
            <pre>{{ subscriptionText }}</pre>
            <p class="muted small">{{ $t("Also in this collection's requests:") }} <code v-pre>{{pushSubscription}}</code> · <code v-pre>{{pushEndpoint}}</code></p>
          </div>
        </template>

        <h3>{{ $t("FCM (Firebase)") }} <span v-if="environmentName" class="muted small">· {{ environmentName }}</span></h3>
        <template v-if="state.fcm">
          <div class="row">
            <span class="dot" :class="{ on: state.fcm.listening }"></span>
            <span class="small">{{ state.fcm.listening ? $t("Listening") : $t("Not listening") }}</span>
            <span class="muted small">· {{ state.fcm.projectId }}</span>
            <span class="grow"></span>
            <button class="ghost small" :class="{ danger: confirmForget === 'fcm' }" :disabled="!!busy" @click="forget('fcm')">
              {{ confirmForget === "fcm" ? $t("Click again to forget it") : $t("Forget this registration") }}
            </button>
          </div>
          <div class="sub">
            <div class="sub-head">
              <span class="small">{{ $t("FCM token for your backend") }}</span>
              <button class="ghost small" @click="copy('token', state.fcm.token)">{{ copied === "token" ? $t("Copied") : $t("Copy") }}</button>
            </div>
            <pre>{{ state.fcm.token }}</pre>
            <p class="muted small">
              {{ $t("Also in this environment's requests:") }} <code v-pre>{{pushToken}}</code>.
              {{ $t("Send to it from your backend, or from the Firebase console (Messaging → test message).") }}
            </p>
          </div>
        </template>
        <template v-else-if="state.firebaseProject">
          <p class="muted small">{{ $t("Pulpo registers as a device in the Firebase project {0}, as a web app would. Your backend sends to its token as to any other.", { 0: state.firebaseProject }) }}</p>
          <div class="row">
            <button class="primary" :disabled="!!busy" @click="registerFcm">{{ busy === "fcm" ? $t("Registering…") : $t("Register in Firebase") }}</button>
          </div>
        </template>
        <p v-else class="muted small">{{ firebaseProblemText }}</p>

        <p v-if="problem" class="warn">{{ problem }}</p>
        <p v-if="note" class="muted small">{{ note }}</p>

        <div v-if="state.subscription || state.fcm" class="list-head">
          <h3>{{ $t("Received") }} <span class="muted small">({{ messages.length }})</span></h3>
          <button v-if="messages.length" class="ghost small" @click="clear">{{ $t("Clear") }}</button>
        </div>
        <p v-if="(state.subscription || state.fcm) && !messages.length" class="muted small">{{ $t("Nothing yet. Pushes arrive here while Pulpo is open, also with this panel closed.") }}</p>
        <ul class="messages">
          <li v-for="m in messages" :key="m.receivedAt + m.text" :class="{ open: openAt === m.receivedAt }">
            <button class="msg" @click="openAt = openAt === m.receivedAt ? null : m.receivedAt">
              <span class="muted small">{{ time(m) }}</span>
              <span class="src">{{ m.source === "fcm" ? "FCM" : "Web Push" }}</span>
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
.src {
  font-size: 11px;
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 0 5px;
  opacity: 0.8;
}
</style>
