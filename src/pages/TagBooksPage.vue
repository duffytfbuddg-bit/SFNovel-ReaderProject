<script setup lang="ts">
import { invoke } from "@tauri-apps/api/core";
import { BookOpen, ChevronLeft, LoaderCircle, Plus, X } from "@lucide/vue";
import { computed, onMounted, ref, watch } from "vue";
import { useRoute, useRouter } from "vue-router";
import NovelCard from "../components/NovelCard.vue";
import PageFrame from "../components/PageFrame.vue";
import { usePicker, useRemote, useWorkspace } from "../desk";
import { useBackLayer } from "../desk/backLayers";
import type { Novel, NovelTagRef } from "../types";
import { formatMonthDay } from "../utils/format";

const MAX_TAGS = 6;
type TagSort = "hot" | "new" | "fav" | "finished";
type CombineMode = "any" | "all";
type SysTagOption = { id: number; tagName: string; novelCount: number };

const route = useRoute();
const router = useRouter();
const workspace = useWorkspace();
const remote = useRemote();
const picker = usePicker();
const typeId = computed(() => Number(route.query.tid));

function initialTags(): NovelTagRef[] {
  const sidRaw = String(route.query.sids || route.query.sid || "");
  const nameRaw = String(route.query.names || route.query.name || "");
  const sids = sidRaw
    .split(",")
    .map((value) => Number(value))
    .filter((value) => Number.isFinite(value) && value > 0);
  const names = nameRaw.split(",");
  return sids
    .map((id, index) => ({ id, name: names[index] || "" }))
    .filter((tag) => tag.name.length > 0);
}

function initialMode(): CombineMode {
  return route.query.mode === "all" ? "all" : "any";
}

function initialSort(): TagSort {
  const value = String(route.query.sort || "");
  return value === "new" || value === "fav" || value === "finished"
    ? value
    : "hot";
}

const tags = ref<NovelTagRef[]>(initialTags());
const mode = ref<CombineMode>(initialMode());
const sort = ref<TagSort>(initialSort());
const results = ref<Novel[]>([]);
const tagCount = ref<number | null>(null);
const loading = ref(true);
const loadingMore = ref(false);
const loadMoreFailed = ref(false);
const failed = ref(false);
const endReached = ref(false);
const page = ref(0);
const pickerOpen = ref(false);
useBackLayer(
  () => pickerOpen.value,
  () => {
    pickerOpen.value = false;
  },
);
const pickerQuery = ref("");
const pickerList = ref<SysTagOption[] | null>(null);
const pickerLoading = ref(false);
const pickerFailed = ref(false);
let requestToken = 0;

const heading = computed(() =>
  tags.value.map((tag) => tag.name).join(mode.value === "all" ? " + " : " / "),
);
const tagsKey = computed(() => tags.value.map((tag) => tag.id).join(","));
const filteredTags = computed(() => {
  const keyword = pickerQuery.value.trim();
  const list = pickerList.value || [];
  return keyword ? list.filter((tag) => tag.tagName.includes(keyword)) : list;
});

function novelKey(novel: Novel) {
  return `${novel.novelId}-${novel.bookshelfType || "novel"}`;
}

async function loadTagCount() {
  if (tags.value.length !== 1 || tags.value[0].id == null) {
    tagCount.value = null;
    return;
  }
  try {
    const detail = await invoke<{ tagName: string; novelCount: number }>("sys_tag_detail", {
      typeId: typeId.value,
      sysTagId: tags.value[0].id,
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
  if (!tags.value.length) {
    loading.value = false;
    endReached.value = true;
    return;
  }
  try {
    const items = await invoke<Novel[]>("novels_by_tag", {
      typeId: typeId.value,
      tags: tags.value.map((tag) => ({ id: tag.id, name: tag.name })),
      mode: mode.value,
      sort: sort.value,
      page: 0,
    });
    if (token !== requestToken) return;
    results.value = items;
    if (items.length === 0) endReached.value = true;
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
      tags: tags.value.map((tag) => ({ id: tag.id, name: tag.name })),
      mode: mode.value,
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
    if (items.length === 0) endReached.value = true;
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

function setMode(next: CombineMode) {
  mode.value = next;
}

function removeTag(id: number | null | undefined) {
  if (tags.value.length <= 1) return;
  tags.value = tags.value.filter((tag) => tag.id !== id);
}

function isSelected(id: number) {
  return tags.value.some((tag) => tag.id === id);
}

function toggleTag(option: SysTagOption) {
  if (isSelected(option.id)) {
    removeTag(option.id);
    return;
  }
  if (tags.value.length >= MAX_TAGS) return;
  tags.value = [...tags.value, { id: option.id, name: option.tagName }];
}

async function loadPickerTags() {
  if (pickerList.value || pickerLoading.value) return;
  pickerLoading.value = true;
  pickerFailed.value = false;
  try {
    pickerList.value = await invoke<SysTagOption[]>("sys_tag_list", {
      typeId: typeId.value,
    });
  } catch {
    pickerFailed.value = true;
  } finally {
    pickerLoading.value = false;
  }
}

function openPicker() {
  pickerOpen.value = true;
  void loadPickerTags();
}

function goBack() {
  workspace.back();
}

watch([typeId, tagsKey, mode], () => {
  void loadFirst();
  void loadTagCount();
});

watch([tags, mode, sort], () => {
  const query: Record<string, string> = {
    sids: tags.value.map((tag) => String(tag.id)).join(","),
    names: tags.value.map((tag) => tag.name).join(","),
    mode: mode.value,
    sort: sort.value,
  };
  if (typeId.value > 0) query.tid = String(typeId.value);
  const current = route.query;
  if (
    String(current.tid || "") === (query.tid || "") &&
    String(current.sids || current.sid || "") === query.sids &&
    String(current.names || current.name || "") === query.names &&
    String(current.mode || "any") === query.mode &&
    String(current.sort || "hot") === query.sort
  )
    return;
  void router.replace({ query });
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
        <h1>{{ heading }}</h1>
        <span v-if="tagCount != null && tags.length === 1" class="tag-count">{{ tagCount.toLocaleString("en-US") }} works</span>
      </header>
      <div class="tag-tools">
        <div class="selected-tags">
          <span v-for="tag in tags" :key="tag.id ?? tag.name" class="tag-chip">
            {{ tag.name }}
            <button
              v-if="tags.length > 1"
              type="button"
              class="tag-remove"
              :aria-label="`Remove ${tag.name}`"
              @click="removeTag(tag.id)"
            >
              <X :size="12" />
            </button>
          </span>
          <button type="button" class="add-tag-button" @click="openPicker">
            <Plus :size="14" />Add tag
          </button>
        </div>
        <div v-if="tags.length > 1" class="mode-options" role="group" aria-label="Combine mode">
          <button
            type="button"
            :class="{ active: mode === 'any' }"
            :aria-pressed="mode === 'any'"
            @click="setMode('any')"
          >
            Any
          </button>
          <button
            type="button"
            :class="{ active: mode === 'all' }"
            :aria-pressed="mode === 'all'"
            @click="setMode('all')"
          >
            All
          </button>
        </div>
      </div>
      <section v-if="pickerOpen" class="tag-picker">
        <div class="picker-tools">
          <input
            v-model="pickerQuery"
            type="search"
            placeholder="Filter tags"
            aria-label="Filter tags"
          />
          <button type="button" class="retry-button" @click="pickerOpen = false">Done</button>
        </div>
        <p v-if="pickerLoading" class="picker-state">Loading</p>
        <div v-else-if="pickerFailed" class="picker-state">
          <span>Loading failed</span>
          <button type="button" class="retry-button" @click="loadPickerTags">Retry</button>
        </div>
        <div v-else class="picker-list">
          <button
            v-for="tag in filteredTags"
            :key="tag.id"
            type="button"
            class="picker-row"
            :class="{ selected: isSelected(tag.id) }"
            @click="toggleTag(tag)"
          >
            <span>{{ tag.tagName }}</span>
            <span class="picker-count">{{ tag.novelCount.toLocaleString("en-US") }}</span>
          </button>
        </div>
      </section>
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
.tag-tools {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 10px;
}
.selected-tags {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
.tag-chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 5px 6px 5px 10px;
  border-radius: 999px;
  color: #483f39;
  background: #f4f4f4;
  font-size: 12px;
}
.tag-remove {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  padding: 0;
  border: 0;
  border-radius: 50%;
  color: #8e7669;
  background: transparent;
  cursor: pointer;
}
.tag-remove:hover {
  color: #fff;
  background: #e18760;
}
.add-tag-button {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 6px 12px;
  border: 1px dashed #e7bda9;
  border-radius: 999px;
  color: #8d5948;
  background: #fffaf6;
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}
.mode-options {
  display: flex;
  gap: 4px;
  margin-left: auto;
  padding: 3px;
  border-radius: 999px;
  background: rgba(255, 253, 250, 0.86);
}
.mode-options button {
  padding: 5px 12px;
  border: 0;
  border-radius: 999px;
  color: #8e7669;
  background: transparent;
  font: inherit;
  font-size: 13px;
  cursor: pointer;
}
.mode-options button.active {
  color: #fff;
  background: #e18760;
}
.tag-picker {
  margin-bottom: 16px;
  padding: 12px;
  border: 1px solid #efe6dd;
  border-radius: 14px;
  background: rgba(255, 253, 250, 0.86);
}
.picker-tools {
  display: flex;
  gap: 8px;
  margin-bottom: 10px;
}
.picker-tools input {
  flex: 1;
  min-width: 0;
  padding: 8px 12px;
  border: 1px solid #e8d9ce;
  border-radius: 10px;
  color: #453a34;
  background: #fff;
  font: inherit;
  font-size: 14px;
}
.picker-list {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 6px;
  max-height: 320px;
  overflow-y: auto;
}
.picker-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 8px 12px;
  border: 1px solid #efe6dd;
  border-radius: 10px;
  color: #483f39;
  background: #fff;
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}
.picker-row.selected {
  border-color: #e18760;
  background: #fff3ec;
  color: #a9573c;
}
.picker-count {
  color: #a28e82;
  font-size: 12px;
}
.picker-state {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 12px 0;
  color: #766960;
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
  .novel-grid,
  .picker-list {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
