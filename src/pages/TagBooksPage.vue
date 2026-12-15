<script setup lang="ts">
import { invoke } from "@tauri-apps/api/core";
import { BookOpen, ChevronLeft, LoaderCircle } from "@lucide/vue";
import { computed, onMounted, ref } from "vue";
import { useRoute, useRouter } from "vue-router";
import NovelCard from "../components/NovelCard.vue";
import PageFrame from "../components/PageFrame.vue";
import { usePicker, useRemote, useWorkspace } from "../desk";
import type { Novel } from "../types";
import { formatMonthDay } from "../utils/format";

const route = useRoute();
const router = useRouter();
const workspace = useWorkspace();
const remote = useRemote();
const picker = usePicker();
const typeId = computed(() => Number(route.query.tid));
const sysTagId = computed(() => Number(route.query.sid));
const tagName = computed(() => String(route.query.name || ""));
const results = ref<Novel[]>([]);
const loading = ref(true);
const failed = ref(false);

async function load() {
  loading.value = true;
  failed.value = false;
  try {
    results.value = await invoke<Novel[]>("novels_by_tag", {
      typeId: typeId.value,
      sysTagId: sysTagId.value,
    });
  } catch {
    failed.value = true;
  } finally {
    loading.value = false;
  }
}

onMounted(() => void load());

function goBack() {
  if (window.history.length > 1) {
    router.back();
  } else {
    void workspace.navigate("discover");
  }
}
</script>

<template>
  <PageFrame>
    <main class="tag-page">
      <header class="tag-header">
        <button type="button" class="back-button" title="Back" @click="goBack">
          <ChevronLeft :size="20" /><span>Back</span>
        </button>
        <h1>{{ tagName }}</h1>
        <span v-if="!loading && !failed" class="tag-count">{{ results.length }} works</span>
      </header>
      <div v-if="loading" class="empty-state">
        <LoaderCircle class="spin" :size="26" />
        <p>Searching works</p>
      </div>
      <div v-else-if="failed" class="empty-state">
        <BookOpen :size="28" />
        <p>Loading failed</p>
        <button type="button" class="retry-button" @click="load">Retry</button>
      </div>
      <div v-else-if="!results.length" class="empty-state">
        <BookOpen :size="28" />
        <p>No works with this tag yet</p>
      </div>
      <div v-else class="novel-grid">
        <NovelCard
          v-for="novel in results"
          :key="`${novel.novelId}-${novel.bookshelfType || 'novel'}`"
          :novel="novel"
          :format-date="formatMonthDay"
          @select="picker.openChapterPicker"
          @detail="remote.openRemoteBookDetail"
        />
      </div>
    </main>
  </PageFrame>
</template>

<style scoped>
.tag-page {
  min-width: 0;
  height: 100%;
  padding: 0 42px 34px 18px;
  overflow-y: auto;
  scrollbar-gutter: stable;
}
.tag-header {
  display: flex;
  align-items: center;
  gap: 14px;
  margin: 18px 0 16px;
}
.tag-header h1 {
  margin: 0;
  font-size: 20px;
  color: #453a34;
}
.back-button {
  display: inline-flex;
  min-height: 38px;
  flex: none;
  align-items: center;
  gap: 3px;
  padding: 0 13px 0 8px;
  border: 1px solid #e8d9ce;
  border-radius: 12px;
  color: #735f54;
  background: rgba(255, 253, 250, 0.86);
  font: inherit;
  font-size: 14px;
  cursor: pointer;
}
.back-button:hover {
  border-color: #ddb29c;
  color: #a9573c;
  background: #fffaf6;
}
.tag-count {
  color: #a28e82;
  font-size: 13px;
}
.empty-state {
  display: grid;
  justify-items: center;
  gap: 10px;
  padding: 48px 0;
  color: #766960;
}
.retry-button {
  padding: 8px 18px;
  border: 1px solid #e7bda9;
  border-radius: 11px;
  color: #8d5948;
  background: #fffaf6;
  font: inherit;
  font-size: 14px;
  font-weight: 600;
  cursor: pointer;
}
.novel-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}
@media (max-width: 760px) {
  .tag-page {
    padding: 0 12px 24px;
  }
  .novel-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
