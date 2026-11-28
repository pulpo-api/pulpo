<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from "vue";

/** A button that opens a small menu under it; closes on a click outside or Esc. */
const props = defineProps<{ title: string; align?: "left" | "right" }>();
const open = ref(false);
const root = ref<HTMLElement | null>(null);

function onDown(e: MouseEvent) {
  if (root.value && !root.value.contains(e.target as Node)) open.value = false;
}
function onKey(e: KeyboardEvent) {
  if (e.key === "Escape") open.value = false;
}
watch(open, (value) => {
  if (value) {
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
  } else {
    document.removeEventListener("mousedown", onDown);
    document.removeEventListener("keydown", onKey);
  }
});
onBeforeUnmount(() => (open.value = false));
const close = () => (open.value = false);
defineExpose({ close });
</script>

<template>
  <div ref="root" class="menu-button">
    <button
      class="icon-btn"
      :class="{ on: open }"
      :title="props.title"
      :aria-label="props.title"
      aria-haspopup="menu"
      :aria-expanded="open"
      @click="open = !open"
    >
      <slot name="button" />
    </button>
    <div v-if="open" class="menu" :class="props.align ?? 'right'" role="menu">
      <slot :close="close" />
    </div>
  </div>
</template>

<style scoped>
.menu-button {
  position: relative;
  display: inline-flex;
}
.menu {
  position: absolute;
  top: calc(100% + 6px);
  z-index: 20;
  min-width: 220px;
  padding: 6px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--surface);
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.35);
  display: flex;
  flex-direction: column;
  gap: 1px;
}
.menu.right {
  right: 0;
}
.menu.left {
  left: 0;
}
.menu :slotted(.menu-item) {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  padding: 7px 10px;
  border: none;
  border-radius: 6px;
  background: none;
  color: var(--text);
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
}
.menu :slotted(.menu-item:hover) {
  background: var(--surface-2);
}
.menu :slotted(.menu-item kbd) {
  margin-left: auto;
  color: var(--muted);
  font: 11px var(--mono, monospace);
}
.menu :slotted(.menu-item.danger) {
  color: var(--m-delete);
}
.menu :slotted(.menu-sep) {
  height: 1px;
  margin: 4px 2px;
  background: var(--border);
}
.menu :slotted(.menu-row) {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 5px 10px;
  color: var(--muted);
  font-size: 12.5px;
}
.menu :slotted(.menu-row select) {
  margin-left: auto;
  padding: 4px 6px;
  border: 1px solid var(--border);
  border-radius: 6px;
  background: var(--surface-2);
  color: var(--text);
  font-size: 12.5px;
}
</style>
