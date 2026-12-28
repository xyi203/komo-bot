/** 某个时区在某一刻离 UTC 多远，写成 `GMT+08:00`；认不出的时区是 `undefined`。 */
function offset(zone: string, at: Date): string | undefined {
  try {
    return new Intl.DateTimeFormat("en-US", { timeZone: zone, timeZoneName: "longOffset" }).formatToParts(at).find((part) => part.type === "timeZoneName")?.value;
  } catch {
    return undefined;
  }
}

/** 两个时区走的是不是同一个钟：名字不同（Asia/Shanghai 与 PRC）不要紧，冬夏两季的偏移都一样就算；认不出的当作一样，不拿它打扰人。 */
export function sameClock(a: string, b: string, now = new Date()): boolean {
  if (a === b) return true;
  return [0, 6].every((month) => {
    const at = new Date(Date.UTC(now.getUTCFullYear(), month, 15));
    const [x, y] = [offset(a, at), offset(b, at)];
    return !x || !y || x === y;
  });
}
