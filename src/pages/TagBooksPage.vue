<script setup lang="ts">
import { invoke } from "@tauri-apps/api/core";
import { BookOpen, ChevronLeft, LoaderCircle } from "@lucide/vue";
import { computed, onMounted, ref, watch } from "vue";
import { useRoute, useRouter } from "vue-router";
import NovelCard from "../components/NovelCard.vue";
import PageFrame from "../components/PageFrame.vue";
import { usePicker, useRemote, useWorkspace } from "../desk";
import type { Novel } from "../types";
import { formatMonthDay } from "../utils/format";

const PAGE_SIZE = 20;
type TagSort = "hot" | "new" | "fav" | "finished";

const route = useRoute();
const router = useRouter();
const workspace = useWorkspace();
const remote = useRemote();
const picker = usePicker();
const typeId = computed(() => Number(route.query.tid));
const sysTagId = computed(() => Number(route.query.sid));
const tagName = computed(() => String(route.query.name || ""));
const sort = ref<TagSort>("hot");
const results = ref<Novel[]>([]);
const tagCount = ref<number | null>(null);
const loading = ref(true);
const loadingMore = ref(false);
const loadMoreFailed = ref(false);
const failed = ref(false);
const endReached = ref(false);
const page = ref(0);
let requestToken = 0;

function novelKey(novel: Novel) {
  return `${novel.novelId}-${novel.bookshelfType || "novel"}`;
}

async function loadTagCount() {
  try {
    const detail = await invoke<{ tagName: string; novelCount: number }>("sys_tag_detail", {
      typeId: typeId.value,
      sysTagId: sysTagId.value,
    });
    tagCount.value = detail.novelCount;
  } catch {
    tagCount.value = null;
  }
}

async function loadFirst() {
  const token = ++requestToken;
  loading.value = true;
  failed.value = false;
  endReached.value = false;
  page.value = 0;
  results.value = [];
  try {
    const items = await invoke<Novel[]>("novels_by_tag", {
      typeId: typeId.value,
      sysTagId: sysTagId.value,
      tagName: tagName.value,
      sort: sort.value,
      page: 0,
    });
    if (token !== requestToken) return;
    results.value = items;
    if (items.length < PAGE_SIZE) endReached.value = true;
  } catch {
    if (token === requestToken) failed.value = true;
  } finally {
    if (token === requestToken) loading.value = false;
  }
}

async function loadMore() {
  if (loading.value || loadingMore.value || endReached.value || failed.value) return;
  const token = requestToken;
  loadingMore.value = true;
  loadMoreFailed.value = false;
  try {
    const next = page.value + 1;
    const items = await invoke<Novel[]>("novels_by_tag", {
      typeId: typeId.value,
      sysTagId: sysTagId.value,
      tagName: tagName.value,
      sort: sort.value,
      page: next,
    });
    if (token !== requestToken) return;
    page.value = next;
    const seen = new Set(results.value.map(novelKey));
    for (const item of items) {
      const key = novelKey(item);
      if (!seen.has(key)) {
        seen.add(key);
        results.value.push(item);
      }
    }
    if (items.length < PAGE_SIZE) endReached.value = true;
  } catch {
    if (token === requestToken) loadMoreFailed.value = true;
  } finally {
    if (token === requestToken) loadingMore.value = false;
  }
}

function setSort(next: TagSort) {
  if (sort.value === next) return;
  sort.value = next;
  void loadFirst();
}

function goBack() {
  if (window.history.length > 1) {
    router.back();
  } else {
    void workspace.navigate("discover");
  }
}

watch([typeId, sysTagId], () => {
  void loadFirst();
  void loadTagCount();
});

onMounted(() => {
  void loadFirst();
  void loadTagCount();
});
</script>

<template>
  <PageFrame>
    <main class="tag-page">
      <header class="tag-header">
        <button type="button" class="back-button" title="Back" @click="goBack">
          <ChevronLeft :size="20" /><span>Back</span>
        </button>
        <h1>{{ tagName }}</h1>
        <span v-if="tagCount != null" class="tag-count">{{ tagCount.toLocaleString("en-US") }} works</span>
      </header>
      <div class="sort-tabs" role="group" aria-label="Sort">
        <button
          type="button"
          :class="{ active: sort === 'hot' }"
          :aria-pressed="sort === 'hot'"
          @click="setSort('hot')"
        >
          Popular
        </button>
        <button
          type="button"
          :class="{ active: sort === 'new' }"
          :aria-pressed="sort === 'new'"
          @click="setSort('new')"
        >
          Newest
        </button>
        <button
          type="button"
          :class="{ active: sort === 'fav' }"
          :aria-pressed="sort === 'fav'"
          @click="setSort('fav')"
        >
          Favorites
        </button>
        <button
          type="button"
          :class="{ active: sort === 'finished' }"
          :aria-pressed="sort === 'finished'"
          @click="setSort('finished')"
        >
          Completed
        </button>
      </div>
      <div v-if="loading" class="empty-state">
        <LoaderCircle class="spin" :size="26" />
        <p>Searching works</p>
      </div>
      <div v-else-if="failed" class="empty-state">
        <BookOpen :size="28" />
        <p>Loading failed</p>
        <button type="button" class="retry-button" @click="loadFirst">Retry</button>
      </div>
      <div v-else-if="!results.length" class="empty-state">
        <BookOpen :size="28" />
        <p>No works with this tag yet</p>
      </div>
      <template v-else>
        <div class="novel-grid">
          <NovelCard
            v-for="novel in results"
            :key="novelKey(novel)"
            :novel="novel"
            :format-date="formatMonthDay"
            @select="picker.openChapterPicker"
            @detail="remote.openRemoteBookDetail"
          />
        </div>
        <div class="load-more">
          <span v-if="loadingMore" class="load-more-state">
            <LoaderCircle class="spin" :size="18" />Loading
          </span>
          <button
            v-else-if="loadMoreFailed"
            type="button"
            class="retry-button"
            @click="loadMore"
          >
            Retry
          </button>
          <button
            v-else-if="!endReached"
            type="button"
            class="retry-button"
            @click="loadMore"
          >
            Load more
          </button>
          <span v-else class="load-more-state">No more works</span>
        </div>
      </template>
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
  margin: 18px 0 8px;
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
.sort-tabs {
  display: flex;
  gap: 28px;
  margin-bottom: 16px;
  border-bottom: 1px solid #efe6dd;
}
.sort-tabs button {
  padding: 10px 2px;
  border: 0;
  border-bottom: 2px solid transparent;
  margin-bottom: -1px;
  color: #8e7669;
  background: none;
  font: inherit;
  font-size: 14px;
  cursor: pointer;
}
.sort-tabs button.active {
  color: #e5484d;
  border-bottom-color: #e5484d;
  font-weight: 600;
}
.empty-state,
.load-more {
  display: grid;
  justify-items: center;
  gap: 10px;
  padding: 32px 0;
  color: #766960;
}
.load-more-state {
  display: inline-flex;
  align-items: center;
  gap: 8px;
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
