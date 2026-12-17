<script setup lang="ts">
import { computed } from "vue";
import { t } from "../i18n";

/** The column at the left edge, as in Postman: what the side panel shows, and the tools. */
export type SideView = "collections" | "environments" | "history";
export type Tool = "contracts" | "mock" | "capture" | "push" | "plugins" | "git" | "chat" | "ai" | "open";

defineProps<{
  view: SideView;
  persistent: boolean;
  driftCount: number;
  aiLive: boolean;
  chatOpen: boolean;
}>();
const emit = defineEmits<{ view: [view: SideView]; tool: [tool: Tool] }>();

/** 24×24 line icons, drawn with the text colour. */
const ICONS: Record<SideView | Tool, string> = {
  collections: "M3 6.5h6l2 2h10V19H3z",
  environments: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M3 12h18M12 3c3.2 3 3.2 15 0 18M12 3c-3.2 3-3.2 15 0 18",
  history: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M12 7v5l3.5 2",
  contracts: "M8.5 6.5 3 12l5.5 5.5M15.5 6.5 21 12l-5.5 5.5M13.5 4.5l-3 15",
  mock: "M4 4h16v6H4zM4 14h16v6H4zM7.5 7h.01M7.5 17h.01",
  capture: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6",
  push: "M6 16v-5a6 6 0 0 1 12 0v5l2 2H4zM10 20.5a2 2 0 0 0 4 0",
  plugins: "M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4",
  git: "M3.5 6a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0M3.5 18a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0M15.5 6a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0M6 8.5v7M18 8.5c0 5-7 4-11 7.5",
  chat: "M4 5h16v11H9l-5 4z",
  ai: "M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2zM19 3v4M17 5h4",
  open: "M3 6.5h6l2 2h10V19H3zM12 14h6M15.5 11.5 18 14l-2.5 2.5",
};

const VIEWS = computed<{ id: SideView; label: string; hint: string }[]>(() => [
  { id: "collections", label: t("Collections"), hint: t("Requests, folders and flows") },
  { id: "environments", label: t("Environments"), hint: t("Environments and their variables") },
  { id: "history", label: t("History"), hint: t("History: everything you sent") },
]);
const TOOLS = computed<{ id: Tool; label: string; hint: string; desktop?: boolean }[]>(() => [
  { id: "contracts", label: t("APIs"), hint: t("API contracts of this repository"), desktop: true },
  { id: "mock", label: t("Mock"), hint: t("Mock server: your examples as a fake API"), desktop: true },
  { id: "capture", label: t("Capture"), hint: t("Capture traffic: what an app sends to its API"), desktop: true },
  { id: "push", label: t("Push"), hint: t("Push notifications: receive what your backend sends, without a phone"), desktop: true },
  { id: "plugins", label: t("Plugins"), hint: t("Plugins: template functions and auths in JavaScript"), desktop: true },
  { id: "git", label: t("Git"), hint: t("Git: changes, commit, branches, pull and push"), desktop: true },
  { id: "chat", label: t("AI chat"), hint: t("Chat with your AI") },
  { id: "ai", label: t("Your AI"), hint: t("Your AI: connect it and let it see the app") },
]);
</script>

<template>
  <nav class="activity" :aria-label="$t('Sections')">
    <img class="logo" src="/pulpo.svg" alt="Pulpo" width="30" height="30" />
    <button
      v-for="v in VIEWS"
      :key="v.id"
      class="item"
      :class="{ on: view === v.id }"
      :title="v.hint"
      :aria-pressed="view === v.id"
      @click="emit('view', v.id)"
    >
      <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="ICONS[v.id]" /></svg>
      <span>{{ v.label }}</span>
    </button>
    <span class="rule"></span>
    <template v-for="tool in TOOLS" :key="tool.id">
      <button
        v-if="persistent || !tool.desktop"
        class="item"
        :class="{ on: (tool.id === 'chat' && chatOpen) || (tool.id === 'ai' && aiLive) }"
        :title="tool.id === 'contracts' && driftCount ? $t('{0} folder(s) out of step with their API contract', { 0: driftCount }) : tool.hint"
        @click="emit('tool', tool.id)"
      >
        <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="ICONS[tool.id]" /></svg>
        <span>{{ tool.label }}</span>
        <b v-if="tool.id === 'contracts' && driftCount" class="badge">{{ driftCount }}</b>
      </button>
    </template>
    <span class="grow"></span>
    <button v-if="persistent" class="item" :title="$t('Open another folder')" @click="emit('tool', 'open')">
      <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="ICONS.open" /></svg>
      <span>{{ $t("Open") }}</span>
    </button>
  </nav>
</template>

<style scoped>
.activity {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 2px;
  padding: 10px 6px;
  background: var(--bg);
  border-right: 1px solid var(--border);
  overflow-y: auto;
  min-height: 0;
}
.logo {
  align-self: center;
  margin: 2px 0 10px;
}
.item {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 3px;
  padding: 7px 2px;
  border: none;
  border-radius: 8px;
  background: none;
  color: var(--muted);
  font-size: 10px;
  line-height: 1.15;
  cursor: pointer;
  text-align: center;
}
.item:hover {
  color: var(--text);
  background: var(--surface);
}
.item.on {
  color: var(--text);
  background: var(--surface);
  box-shadow: inset 2px 0 0 var(--accent);
}
.item svg {
  width: 21px;
  height: 21px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.6;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.item span {
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.badge {
  position: absolute;
  top: 3px;
  right: 8px;
  min-width: 15px;
  padding: 0 4px;
  border-radius: 8px;
  background: var(--accent);
  color: #fff;
  font-size: 10px;
}
.rule {
  height: 1px;
  margin: 6px 8px;
  background: var(--border);
}
.grow {
  flex: 1;
}
</style>
