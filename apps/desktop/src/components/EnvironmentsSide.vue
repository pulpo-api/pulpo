<script setup lang="ts">
import { ref } from "vue";
import type { Environment } from "../workspace";

/** The side panel's Environments view, as in Postman: pick the one in use, open the editor. */
defineProps<{ environments: Environment[]; activeId: string }>();
const emit = defineEmits<{ select: [id: string]; edit: []; create: [name: string] }>();

const creating = ref(false);
const name = ref("");

function create() {
  const value = name.value.trim();
  creating.value = false;
  name.value = "";
  if (value) emit("create", value);
}
</script>

<template>
  <section class="side">
    <header>
      <strong>{{ $t("Environments") }}</strong>
      <button class="ghost small" :title="$t('New environment')" @click="creating = true">+</button>
      <button class="ghost small" :title="$t('Edit variables and secrets')" @click="emit('edit')">✎</button>
    </header>
    <input
      v-if="creating"
      v-model="name"
      class="draft"
      :placeholder="$t('Environment name, then Enter')"
      @keydown.enter="create"
      @keydown.esc="creating = false"
      @blur="create"
    />
    <button class="env" :class="{ on: activeId === '' }" @click="emit('select', '')">
      <span class="name">{{ $t("No environment") }}</span>
      <span v-if="activeId === ''" class="check">✓</span>
    </button>
    <span class="rule"></span>
    <button
      v-for="env in environments"
      :key="env.id"
      class="env"
      :class="{ on: activeId === env.id }"
      :title="$t('Use {0}; double-click to edit it', { 0: env.name })"
      @click="emit('select', env.id)"
      @dblclick="emit('edit')"
    >
      <span class="name">{{ env.name }}</span>
      <span class="muted count">{{ env.variables.length }}</span>
      <span v-if="activeId === env.id" class="check">✓</span>
    </button>
    <p v-if="!environments.length" class="muted small">{{ $t("No environments yet: + creates one.") }}</p>
  </section>
</template>

<style scoped>
.side {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 0;
  overflow-y: auto;
}
header {
  display: flex;
  align-items: center;
  gap: 4px;
  margin-bottom: 6px;
}
header strong {
  flex: 1;
}
.env {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 10px;
  border: none;
  border-radius: 6px;
  background: none;
  color: var(--text);
  text-align: left;
  cursor: pointer;
}
.env:hover {
  background: var(--bg);
}
.env.on {
  background: var(--accent-soft);
}
.name {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.count {
  font-size: 11px;
}
.check {
  color: var(--ok);
  font-weight: 700;
}
.rule {
  height: 1px;
  margin: 4px 0;
  background: var(--border);
}
.small {
  font-size: 12px;
}
.draft {
  margin-bottom: 4px;
}
</style>
