<script setup lang="ts">
import { RefreshCw } from "@lucide/vue";

const props = defineProps<{ labeled?: boolean; onRefresh?: () => void }>();

function refresh() {
  if (props.onRefresh) {
    props.onRefresh();
  } else {
    window.location.reload();
  }
}
</script>

<template>
  <button
    class="refresh-page-button"
    :class="{ labeled }"
    title="Refresh page"
    aria-label="Refresh page"
    @click="refresh"
  >
    <RefreshCw :size="20" /><span v-if="labeled">Refresh page</span>
  </button>
</template>

<style scoped>
.refresh-page-button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  width: 44px;
  height: 44px;
  flex: none;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.65);
  border-radius: 50%;
  color: #735f54;
  background: rgba(255, 253, 250, 0.88);
  box-shadow: 0 4px 16px rgba(80, 50, 35, 0.18);
  font: inherit;
  cursor: pointer;
}
.refresh-page-button:hover {
  color: #a9573c;
  background: #fffaf6;
}
.refresh-page-button.labeled {
  width: 100%;
  height: auto;
  margin-top: 12px;
  padding: 10px 12px;
  border: 1px solid #f1c8b3;
  border-radius: 12px;
  color: #9b573e;
  background: #fff7f2;
  box-shadow: none;
  font-size: 14px;
}
.refresh-page-button.labeled:hover {
  color: #fff;
  border-color: var(--theme-color);
  background: var(--theme-color);
}
@media (max-width: 760px) {
  .refresh-page-button.labeled {
    width: 40px;
    height: 40px;
    margin: 0;
    padding: 0;
    border: 0;
    border-radius: 12px;
    color: #a17367;
    background: rgba(255, 255, 255, 0.58);
  }
  .refresh-page-button.labeled span {
    display: none;
  }
}
</style>
