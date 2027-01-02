// 朗读一条消息：浏览器自带的语音。同一时刻只读一条，再点就停。
import { useSyncExternalStore } from "react";
import { plainText } from "./plain-text.ts";

let current: { id: string; utterance: SpeechSynthesisUtterance } | undefined;
const listeners = new Set<() => void>();

function set(next: typeof current) {
  current = next;
  for (const listener of listeners) listener();
}

export const canSpeak = () => typeof window !== "undefined" && "speechSynthesis" in window;

export function toggleSpeech(id: string, markdown: string) {
  const was = current?.id;
  window.speechSynthesis.cancel();
  set(undefined);
  if (was === id) return;
  const text = plainText(markdown);
  const utterance = new SpeechSynthesisUtterance(text);
  utterance.lang = /[\u4e00-\u9fff]/.test(text) ? "zh-CN" : "en-US";
  utterance.onend = utterance.onerror = () => current?.utterance === utterance && set(undefined);
  set({ id, utterance });
  window.speechSynthesis.speak(utterance);
}

export function useSpeaking(id: string): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => current?.id === id,
    () => false,
  );
}
