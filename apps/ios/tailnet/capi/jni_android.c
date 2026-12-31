// 把 main.go 导出的 C 函数接到 Kotlin 的 dev.komo.android.Tailnet。
// 文字两头都走 UTF-8 的 byte[]：JNI 自己的字符串是改过的 UTF-8，遇到表情会出错。
#include <jni.h>
#include <stdlib.h>
#include <string.h>

#include "_cgo_export.h"

static jbyteArray reply(JNIEnv *env, char *text) {
  jsize size = (jsize)strlen(text);
  jbyteArray out = (*env)->NewByteArray(env, size);
  if (out != NULL) (*env)->SetByteArrayRegion(env, out, 0, size, (const jbyte *)text);
  KomoTailnetFree(text);
  return out;
}

static jbyteArray with_text(JNIEnv *env, jbyteArray value, char *(*call)(char *)) {
  jsize size = (*env)->GetArrayLength(env, value);
  char *text = malloc((size_t)size + 1);
  if (text == NULL) return NULL;
  (*env)->GetByteArrayRegion(env, value, 0, size, (jbyte *)text);
  text[size] = '\0';
  jbyteArray out = reply(env, call(text));
  free(text);
  return out;
}

#define EXPORT(name) JNIEXPORT jbyteArray JNICALL Java_dev_komo_android_Tailnet_##name

EXPORT(nativeAccountProxy)(JNIEnv *env, jclass self, jbyteArray config) { return with_text(env, config, KomoAccountProxy); }
EXPORT(nativeAccountCheck)(JNIEnv *env, jclass self, jbyteArray config) { return with_text(env, config, KomoAccountCheck); }
EXPORT(nativeAccountPage)(JNIEnv *env, jclass self) { return reply(env, KomoAccountPage()); }
EXPORT(nativeAccountNewAddress)(JNIEnv *env, jclass self) { return reply(env, KomoAccountNewAddress()); }
EXPORT(nativeAccountSignedIn)(JNIEnv *env, jclass self, jbyteArray cookie) { return with_text(env, cookie, KomoAccountSignedIn); }
EXPORT(nativeAccountPause)(JNIEnv *env, jclass self) { return reply(env, KomoAccountPause()); }
EXPORT(nativeAccountNetworkMoved)(JNIEnv *env, jclass self) { return reply(env, KomoAccountNetworkMoved()); }
