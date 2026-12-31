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

EXPORT(nativeStart)(JNIEnv *env, jclass self, jbyteArray config) { return with_text(env, config, KomoTailnetStart); }
EXPORT(nativeStatus)(JNIEnv *env, jclass self) { return reply(env, KomoTailnetStatus()); }
EXPORT(nativeLogin)(JNIEnv *env, jclass self) { return reply(env, KomoTailnetLogin()); }
EXPORT(nativeLogout)(JNIEnv *env, jclass self) { return reply(env, KomoTailnetLogout()); }
EXPORT(nativeFind)(JNIEnv *env, jclass self) { return reply(env, KomoTailnetFind()); }
EXPORT(nativeProxy)(JNIEnv *env, jclass self, jbyteArray target) { return with_text(env, target, KomoTailnetProxy); }
EXPORT(nativePage)(JNIEnv *env, jclass self, jbyteArray target) { return with_text(env, target, KomoTailnetPage); }
EXPORT(nativeResume)(JNIEnv *env, jclass self) { return reply(env, KomoTailnetResume()); }
EXPORT(nativeNetworkChanged)(JNIEnv *env, jclass self, jbyteArray name) { return with_text(env, name, KomoTailnetNetworkChanged); }
