// 模型胶囊的纯逻辑（不碰界面与文案，node 测试直接跑）。

interface Entry {
  id: string;
  name?: string | null;
  efforts?: string[] | null;
}
interface Current {
  model: string;
  effort?: string | null;
}

/** 胶囊上显示什么、下拉里列哪些档位：模型不在清单里（配置改过）就用 alias 当名字、没有档位。 */
export function chipParts(models: Entry[], current: Current): { name: string; effort: string; efforts: string[] } {
  const entry = models.find((x) => x.id === current.model);
  return { name: entry?.name || current.model, effort: current.effort ?? "", efforts: entry?.efforts ?? [] };
}

/** 选了一个模型要发的 \`PUT\` 体：没换就是 null；换了 effort 一并回默认（新模型未必支持原来的档位）。 */
export function modelBody(id: string, current: Current): { model: string; effort: string } | null {
  return id === current.model ? null : { model: id, effort: "" };
}

/** 选了一个档位要发的 \`PUT\` 体：没换就是 null。 */
export function effortBody(value: string, current: Current): { effort: string } | null {
  return value === (current.effort ?? "") ? null : { effort: value };
}
