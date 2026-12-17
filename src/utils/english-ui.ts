import { invoke, isTauri } from "@tauri-apps/api/core";

const HAN = /[\u3400-\u9fff\uF900-\uFAFF\u{20000}-\u{2FA1F}]/u;
/** DeepL's free endpoint sometimes returns an upgrade banner as the
 * "translation"; it must never be cached or shown. */
const DEEPL_BANNER = /older version of DeepL/;
const TRANSLATABLE_ATTRIBUTES = ["title", "aria-label", "placeholder", "alt"] as const;
type AttributeName = (typeof TRANSLATABLE_ATTRIBUTES)[number];
type TranslationTarget = {
  target: Text | Element;
  key: "#text" | AttributeName;
  raw: string;
  source: string;
  leading: string;
  trailing: string;
  attempts: number;
  masked: string;
};

const cache = new Map<string, string>();
const PERSISTED_CACHE_KEY = "sf-translation-cache-v1";
const PERSISTED_CACHE_LIMIT = 2000;

// UI strings are short and recur on every launch; persisting them makes
// later sessions apply translations instantly instead of re-requesting.
function loadPersistedCache() {
  try {
    const raw = window.localStorage.getItem(PERSISTED_CACHE_KEY);
    if (!raw) return;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return;
    for (const [source, value] of Object.entries(parsed)) {
      if (typeof value === "string" && value && value !== source && !DEEPL_BANNER.test(value)) {
        cache.set(source, value);
      }
    }
  } catch {
    // Storage unavailable (quota/private mode): fall back to memory only.
  }
}

function persistCache() {
  try {
    while (cache.size > PERSISTED_CACHE_LIMIT) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined) break;
      cache.delete(oldest);
    }
    window.localStorage.setItem(
      PERSISTED_CACHE_KEY,
      JSON.stringify(Object.fromEntries(cache)),
    );
  } catch {
    // Ignore storage failures; the in-memory cache still applies.
  }
}

/** Replace each Han character with a full-width space so pending text
 * keeps its layout width without showing Chinese. */
function maskHan(source: string): string {
  return [...source].map((ch) => (HAN.test(ch) ? "\u3000" : ch)).join("");
}
const queuedKeys = new WeakMap<object, Set<string>>();
const appliedValues = new WeakMap<object, Map<string, string>>();
const queue: TranslationTarget[] = [];
let observer: MutationObserver | undefined;
let flushTimer: ReturnType<typeof window.setTimeout> | undefined;
let flushing = false;

function skipped(element: Element | null): boolean {
  return Boolean(
    element?.closest(
      "script, style, noscript, textarea, input, code, pre, [contenteditable='true'], [data-translation-skip], .chapter-text",
    ),
  );
}

/**
 * Attributes such as placeholder live on input/textarea elements themselves,
 * so the text-node exclusions for those hosts must not apply to attributes.
 */
function attributeSkipped(element: Element | null): boolean {
  return Boolean(
    element?.closest(
      "script, style, noscript, [contenteditable='true'], [data-translation-skip], .chapter-text",
    ),
  );
}

function wasApplied(target: object, key: string, value: string): boolean {
  return appliedValues.get(target)?.get(key) === value;
}

function markApplied(target: object, key: string, value: string) {
  let values = appliedValues.get(target);
  if (!values) {
    values = new Map<string, string>();
    appliedValues.set(target, values);
  }
  values.set(key, value);
}

function currentValue(item: TranslationTarget): string | null {
  return item.key === "#text"
    ? (item.target as Text).nodeValue
    : (item.target as Element).getAttribute(item.key);
}

function setValue(item: TranslationTarget, value: string) {
  if (item.key === "#text") {
    (item.target as Text).nodeValue = value;
  } else {
    (item.target as Element).setAttribute(item.key, value);
  }
}

/** True while the node still shows the raw or pending-masked value. */
function pendingCurrent(item: TranslationTarget): boolean {
  const value = currentValue(item);
  return value === item.raw || value === item.masked;
}

function retryOrReveal(item: TranslationTarget) {
  if (item.attempts < 2 && item.target.isConnected && pendingCurrent(item)) {
    const delay = 1200 * (item.attempts + 1);
    item.attempts += 1;
    window.setTimeout(() => {
      if (item.target.isConnected && pendingCurrent(item)) {
        queueTarget(item);
      }
    }, delay);
    return;
  }
  // Retries exhausted: reveal the original rather than leaving the UI
  // blank forever (e.g. provider unset or unreachable). Marking it applied
  // prevents the reveal mutation from re-queueing it in a loop.
  if (item.target.isConnected && currentValue(item) === item.masked) {
    markApplied(item.target, item.key, item.raw);
    setValue(item, item.raw);
  }
}

function release(item: TranslationTarget) {
  const keys = queuedKeys.get(item.target);
  keys?.delete(item.key);
  if (keys?.size === 0) queuedKeys.delete(item.target);
}

function enqueue(target: Text | Element, key: "#text" | AttributeName) {
  if (key === "#text") {
    if (skipped((target as Text).parentElement)) return;
  } else if (attributeSkipped(target as Element)) {
    return;
  }

  const raw =
    key === "#text"
      ? (target as Text).nodeValue || ""
      : (target as Element).getAttribute(key) || "";
  if (!raw || wasApplied(target, key, raw) || !HAN.test(raw)) return;

  const leading = raw.match(/^\s*/)?.[0] || "";
  const trailing = raw.match(/\s*$/)?.[0] || "";
  const source = raw.slice(leading.length, raw.length - trailing.length);
  if (!source || !HAN.test(source)) return;

  const cached = cache.get(source);
  if (cached) {
    const item: TranslationTarget = { target, key, raw, source, leading, trailing, attempts: 0, masked: raw };
    if (target.isConnected && currentValue(item) === raw) {
      const value = leading + cached + trailing;
      markApplied(target, key, value);
      setValue(item, value);
    }
    return;
  }

  const item: TranslationTarget = {
    target,
    key,
    raw,
    source,
    leading,
    trailing,
    attempts: 0,
    masked: leading + maskHan(source) + trailing,
  };
  // Never show Chinese while translation is pending: mask Han characters
  // (layout-preserving full-width spaces) until the result arrives.
  if (target.isConnected && currentValue(item) === raw) {
    setValue(item, item.masked);
  }
  queueTarget(item);
}

function queueTarget(item: TranslationTarget) {
  let keys = queuedKeys.get(item.target);
  if (!keys) {
    keys = new Set<string>();
    queuedKeys.set(item.target, keys);
  }
  if (keys.has(item.key)) return;
  keys.add(item.key);
  queue.push(item);
  scheduleFlush();
}

function scanNode(node: Node) {
  if (node.nodeType === Node.TEXT_NODE) {
    enqueue(node as Text, "#text");
    return;
  }
  if (node.nodeType !== Node.ELEMENT_NODE && node.nodeType !== Node.DOCUMENT_NODE) {
    return;
  }

  const root = node as Element | Document;
  if (root instanceof Element) {
    for (const attribute of TRANSLATABLE_ATTRIBUTES) enqueue(root, attribute);
  }
  // Descendant attributes (e.g. input placeholders) are set before the nodes
  // are inserted, so no attribute mutation fires for them and the text
  // walker below cannot see them. Enqueue them explicitly.
  root.querySelectorAll("*").forEach((element) => {
    for (const attribute of TRANSLATABLE_ATTRIBUTES) enqueue(element, attribute);
  });
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let current: Node | null;
  while ((current = walker.nextNode())) enqueue(current as Text, "#text");
}

function scheduleFlush() {
  if (flushTimer || flushing || queue.length === 0) return;
  flushTimer = window.setTimeout(() => {
    flushTimer = undefined;
    void flushQueue();
  }, 140);
}

async function flushQueue() {
  if (flushing || queue.length === 0) return;
  flushing = true;
  const batch = queue.splice(0, 32);
  const sources = [...new Set(batch.map((item) => item.source))];

  try {
    const translated = await invoke<string[]>("translate_reader_segments", {
      segments: sources,
    });
    if (translated.length !== sources.length) {
      throw new Error("The translator returned an unexpected number of segments.");
    }

    const results = new Map<string, string>();
    let cacheChanged = false;
    sources.forEach((source, index) => {
      const value = translated[index]?.trim();
      if (value && !DEEPL_BANNER.test(value)) {
        // A provider echoing the source back is not a translation; do not
        // cache it, so the next encounter retries instead of reusing Han.
        if (value !== source) {
          cache.set(source, value);
          cacheChanged = true;
        }
        results.set(source, value);
      }
    });
    if (cacheChanged) persistCache();

    for (const item of batch) {
      const value = results.get(item.source);
      if (value && item.target.isConnected && pendingCurrent(item)) {
        const translatedValue = item.leading + value + item.trailing;
        markApplied(item.target, item.key, translatedValue);
        setValue(item, translatedValue);
      }
      release(item);
      if (!value) {
        // Provider returned nothing for this source: retry masked instead
        // of leaving it blank or flashing the Chinese original.
        retryOrReveal(item);
        continue;
      }
      const latest = currentValue(item);
      if (
        latest &&
        latest !== item.raw &&
        latest !== item.masked &&
        HAN.test(latest) &&
        item.target.isConnected
      ) {
        enqueue(item.target, item.key);
      }
    }
  } catch (error) {
    console.warn("[SF Novel Flow] English UI translation failed", error);
    for (const item of batch) {
      release(item);
      retryOrReveal(item);
    }
  } finally {
    flushing = false;
    if (queue.length) scheduleFlush();
  }
}

/**
 * Translate visible Chinese UI labels and book metadata using the translation
 * provider already selected in Settings. Chapter body text and reader headings
 * are deliberately excluded: the reader's Original / English / Bilingual mode
 * owns those elements and must remain authoritative.
 */
export function startEnglishUiTranslation() {
  if (!isTauri() || observer || typeof document === "undefined" || !document.body) {
    return;
  }

  loadPersistedCache();

  observer = new MutationObserver((records) => {
    for (const record of records) {
      if (record.type === "characterData" && record.target instanceof Text) {
        enqueue(record.target, "#text");
      } else if (record.type === "attributes" && record.target instanceof Element) {
        if (TRANSLATABLE_ATTRIBUTES.includes(record.attributeName as AttributeName)) {
          enqueue(record.target, record.attributeName as AttributeName);
        }
      } else if (record.type === "childList") {
        for (const added of record.addedNodes) scanNode(added);
      }
    }
  });

  observer.observe(document.documentElement, {
    subtree: true,
    childList: true,
    characterData: true,
    attributes: true,
    attributeFilter: [...TRANSLATABLE_ATTRIBUTES],
  });
  scanNode(document.body);
}
