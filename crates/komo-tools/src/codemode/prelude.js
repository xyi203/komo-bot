// djs codemode 前置引导脚本（独立编译并固化进进程级 Snapshot，不占用户脚本行号）。
// 宿主预注入了 `__acall`、`__text`、`__console`、`__store`；每次运行调用 `__initRuntime(toolsList, catalog, store)`
// 绑定本次能力面里的工具表、发现目录与会话里存着的 store。
(() => {
  class ToolError extends Error {
    constructor(message) {
      super(message);
      this.name = "ToolError";
    }
  }

  function _formatValue(value) {
    if (typeof value === "string") return value;
    if (value === undefined) return "undefined";
    const seen = new Set();
    return JSON.stringify(
      value,
      (_k, v) => {
        if (typeof v === "bigint") return v.toString();
        if (v instanceof Error) return { name: v.name, message: v.message };
        if (v instanceof Set) return Array.from(v);
        if (v instanceof Map) return Object.fromEntries(v);
        if (v && typeof v === "object") {
          if (seen.has(v)) return "[Circular]";
          seen.add(v);
        }
        return v;
      },
      2,
    );
  }

  // 子调用的结果 { status, text, result }：text() 只打它的 text（失败 / 结果不明加个标记），不把
  // result 里同一份正文再打一遍。要看整个对象用 text(JSON.stringify(r, null, 2))。
  function _toolResultText(value) {
    if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
    const keys = Object.keys(value);
    if (keys.length !== 3 || !("status" in value) || !("result" in value)) return undefined;
    if (typeof value.text !== "string" || typeof value.status !== "string") return undefined;
    // bash 非零退出不算失败：正文开头已有 exit=N。
    const r = value.result;
    const nonzero = r && typeof r === "object" && typeof r.exit_code === "number" && r.exit_code !== 0 && !r.timed_out;
    if (value.status === "failed" && !nonzero) return "[失败] " + value.text;
    if (value.status === "uncertain") return "[结果不明] " + value.text;
    return value.text;
  }

  function text(value) {
    try {
      const shown = _toolResultText(value);
      __text(shown !== undefined ? shown : _formatValue(value));
    } catch (e) {
      throw new ToolError(e && typeof e.message === "string" ? e.message : String(e));
    }
  }

  function _logLine(args) {
    const parts = [];
    for (let i = 0; i < args.length; i++) {
      const v = args[i];
      if (typeof v === "string") parts.push(v);
      else if (v === null) parts.push("null");
      else if (v === undefined) parts.push("undefined");
      else if (typeof v === "object") {
        try {
          parts.push(JSON.stringify(v));
        } catch {
          parts.push(String(v));
        }
      } else {
        parts.push(String(v));
      }
    }
    __console(parts.join(" ") + "\n");
  }

  const console = Object.freeze({
    log(...args) { _logLine(args); },
    info(...args) { _logLine(args); },
    warn(...args) { _logLine(args); },
    error(...args) { _logLine(args); },
    debug(...args) { _logLine(args); },
  });

  // ---------------------------------------------------------------- 工具名相似度与绑定
  function _compact(name) {
    return name.replace(/[_-]/g, "").toLowerCase();
  }

  function _levenshtein(a, b) {
    const row = [];
    for (let j = 0; j <= b.length; j++) row[j] = j;
    for (let i = 0; i < a.length; i++) {
      let prev = row[0];
      row[0] = i + 1;
      for (let j = 0; j < b.length; j++) {
        const cur = row[j + 1];
        row[j + 1] = Math.min(prev + (a[i] === b[j] ? 0 : 1), row[j] + 1, cur + 1);
        prev = cur;
      }
    }
    return row[b.length];
  }

  function _closestTools(toolList, wrong) {
    const wanted = _compact(wrong);
    const ranked = [];
    for (const raw of toolList) {
      const shown = raw.replace(/-/g, "_");
      const have = _compact(shown);
      if (have.includes(wanted) || wanted.includes(have)) {
        ranked.push([0, Math.abs(have.length - wanted.length), shown]);
        continue;
      }
      const dist = _levenshtein(wanted, have);
      if (dist <= Math.ceil(wanted.length / 2)) {
        ranked.push([1, dist, shown]);
      }
    }
    ranked.sort((a, b) => a[0] - b[0] || a[1] - b[1] || (a[2] < b[2] ? -1 : a[2] > b[2] ? 1 : 0));
    return ranked.slice(0, 3).map((x) => "tools." + x[2]);
  }

  function _normalizeArgs(args) {
    if (args === undefined || args === null) return {};
    if (typeof args !== "object" || Array.isArray(args)) {
      throw new ToolError("工具参数必须是对象（如 tools.read({ path: 'a.txt' })）");
    }
    const clean = {};
    for (const [k, v] of Object.entries(args)) {
      if (v !== undefined) clean[k] = v;
    }
    return clean;
  }

  function _bindTool(rawName) {
    async function invoke(args) {
      const clean = _normalizeArgs(args);
      try {
        return await __acall(rawName, clean);
      } catch (e) {
        throw new ToolError(e && typeof e.message === "string" ? e.message : String(e));
      }
    }
    return invoke;
  }

  const _IGNORED_PROPS = new Set([
    "then",
    "toJSON",
    "valueOf",
    "toString",
    "constructor",
    "hasOwnProperty",
  ]);

  // ---------------------------------------------------------------- 工具发现（BM25F + 弱同义词扩展，含 CJK）
  const DEFAULT_SEARCH_LIMIT = 8;
  const _STOP_WORDS = new Set([
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it",
    "of", "on", "or", "that", "the", "this", "to", "with",
  ]);
  const _CJK_RE = /[\u3400-\u9fff\uf900-\ufaff\u3040-\u30ff\uac00-\ud7af]+/g;

  // 常见工具动词的弱权重同义扩展：精确命中始终权重 1.0 排第一；
  // 当服务端没有字面匹配的 `search_*` 而用 `list_*(filter=...)` 等形式建模时仍能稳进前排。
  const _SYNONYMS = Object.freeze({
    search: [["find", 0.45], ["query", 0.45], ["filter", 0.45], ["lookup", 0.4], ["grep", 0.4], ["list", 0.25]],
    find: [["search", 0.45], ["query", 0.45], ["filter", 0.45], ["lookup", 0.4], ["grep", 0.4], ["list", 0.25]],
    query: [["search", 0.45], ["find", 0.45], ["filter", 0.45], ["list", 0.25]],
    filter: [["search", 0.45], ["query", 0.45], ["find", 0.4], ["list", 0.3]],
    list: [["get", 0.25], ["search", 0.25], ["find", 0.25], ["filter", 0.25]],
    get: [["read", 0.4], ["fetch", 0.4], ["show", 0.35], ["view", 0.35], ["describe", 0.3]],
    read: [["get", 0.4], ["fetch", 0.35], ["view", 0.35], ["open", 0.3]],
    create: [["add", 0.45], ["new", 0.4], ["insert", 0.4], ["post", 0.3]],
    add: [["create", 0.45], ["new", 0.4], ["insert", 0.4], ["append", 0.35]],
    update: [["edit", 0.45], ["modify", 0.45], ["patch", 0.45], ["set", 0.35]],
    edit: [["update", 0.45], ["modify", 0.45], ["patch", 0.45], ["write", 0.3]],
    delete: [["remove", 0.45], ["rm", 0.4], ["drop", 0.35], ["destroy", 0.35], ["archive", 0.25]],
    remove: [["delete", 0.45], ["rm", 0.4], ["drop", 0.35]],
    "搜索": [["search", 0.45], ["find", 0.4], ["query", 0.4], ["filter", 0.4], ["list", 0.25]],
    "查找": [["search", 0.45], ["find", 0.45], ["query", 0.4], ["filter", 0.4], ["list", 0.25]],
    "查询": [["query", 0.45], ["search", 0.45], ["filter", 0.4], ["get", 0.3], ["list", 0.25]],
    "筛选": [["filter", 0.45], ["search", 0.4], ["query", 0.4], ["list", 0.25]],
    "列出": [["list", 0.45], ["get", 0.25]],
    "列表": [["list", 0.45], ["get", 0.25]],
    "创建": [["create", 0.45], ["add", 0.4], ["new", 0.35]],
    "新建": [["create", 0.45], ["add", 0.4], ["new", 0.4]],
    "修改": [["update", 0.45], ["edit", 0.45], ["patch", 0.4]],
    "更新": [["update", 0.45], ["edit", 0.4], ["patch", 0.4]],
    "删除": [["delete", 0.45], ["remove", 0.45]],
    "读取": [["read", 0.45], ["get", 0.4], ["fetch", 0.35]],
    "获取": [["get", 0.45], ["read", 0.4], ["fetch", 0.4]],
  });

  const _FIELDS = Object.freeze([
    { w: 3.0, b: 0.5 },  // 0: 工具名 + 命名空间名
    { w: 2.0, b: 0.5 },  // 1: 工具描述 + 参数名
    { w: 1.0, b: 0.3 },  // 2: 参数 schema 描述
    { w: 0.35, b: 0.25 }, // 3: 命名空间描述与 instructions（独立归一，不稀释单工具长度）
  ]);

  function _stem(term) {
    if (term.length > 4 && term.endsWith("ies")) return term.slice(0, -3) + "y";
    if (term.length > 4 && /(ches|shes|sses|xes|zes)$/.test(term)) return term.slice(0, -2);
    if (term.length > 3 && term.endsWith("s") && !term.endsWith("ss")) return term.slice(0, -1);
    return term;
  }

  function _tokenize(value) {
    if (!value) return [];
    const lowered = value
      .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
      .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
      .toLowerCase();
    const terms = [];
    for (const part of lowered.split(/[^a-z0-9]+/)) {
      if (part && !_STOP_WORDS.has(part)) terms.push(_stem(part));
    }
    const cjkRuns = lowered.match(_CJK_RE);
    if (cjkRuns) {
      for (const run of cjkRuns) {
        for (let i = 0; i < run.length; i++) terms.push(run[i]);
        for (let i = 0; i + 1 < run.length; i++) terms.push(run.slice(i, i + 2));
      }
    }
    return terms;
  }

  function _schemaParts(schema, propNames, descParts) {
    if (!schema || typeof schema !== "object" || Array.isArray(schema)) return;
    if (typeof schema.description === "string") descParts.push(schema.description);
    if (schema.properties && typeof schema.properties === "object") {
      for (const [name, prop] of Object.entries(schema.properties)) {
        propNames.push(name);
        _schemaParts(prop, propNames, descParts);
      }
    }
    _schemaParts(schema.items, propNames, descParts);
    for (const key of ["anyOf", "oneOf", "allOf"]) {
      if (Array.isArray(schema[key])) {
        for (const variant of schema[key]) _schemaParts(variant, propNames, descParts);
      }
    }
  }

  function _identifier(name) {
    return name.replace(/[^A-Za-z0-9_]/g, "_");
  }

  let _catalogTools = [];
  let _catalogNamespaces = new Map();

  function _namespaceMatches(ns, query) {
    const qid = _identifier(query);
    for (const candidate of [ns.name, ns.server || ""]) {
      if (candidate && (candidate === query || _identifier(candidate) === qid)) return true;
    }
    return false;
  }

  function _namespaceOf(tool) {
    return tool.namespace ? _catalogNamespaces.get(tool.namespace) : undefined;
  }

  function _toolFieldTexts(tool) {
    const ns = _namespaceOf(tool);
    const propNames = [];
    const schemaDescs = [];
    _schemaParts(tool.parameters, propNames, schemaDescs);
    const ident = [
      tool.name,
      tool.name.replace(/[_-]/g, " "),
      ns ? ns.name : "",
      ns ? ns.server || "" : "",
    ].join(" ");
    const meta = [tool.description || "", propNames.join(" ")].join(" ");
    const schema = schemaDescs.join(" ");
    const nsDoc = ns ? [ns.description || "", ns.instructions || ""].join(" ") : "";
    return [ident, meta, schema, nsDoc];
  }

  function _toolEntry(tool) {
    return { name: _identifier(tool.name), description: tool.description || "" };
  }

  function searchTools(query, limit = DEFAULT_SEARCH_LIMIT, namespace = null) {
    if (typeof query !== "string") throw new ToolError("searchTools() 要一个查询字符串");
    if (!Number.isInteger(limit) || limit <= 0) {
      throw new ToolError("searchTools() 的 limit 要是正整数");
    }
    if (namespace !== null && namespace !== undefined && typeof namespace !== "string") {
      throw new ToolError("searchTools() 的 namespace 要是字符串");
    }
    const pool = _catalogTools.filter((tool) => {
      if (!namespace) return true;
      const ns = _namespaceOf(tool);
      return Boolean(ns && _namespaceMatches(ns, namespace));
    });
    const rawTerms = Array.from(new Set(_tokenize(query)));
    if (!rawTerms.length || !pool.length) return [];

    const rawSet = new Set(rawTerms);
    const allLookupTerms = new Set(rawTerms);
    const concepts = rawTerms.map((term) => {
      const cands = [{ term, w: 1.0, exact: true }];
      const syns = _SYNONYMS[term];
      if (syns) {
        for (const [syn, w] of syns) {
          if (!rawSet.has(syn)) {
            cands.push({ term: syn, w, exact: false });
            allLookupTerms.add(syn);
          }
        }
      }
      return cands;
    });

    const fieldCount = _FIELDS.length;
    const toolTfs = [];
    const toolLens = [];
    const fieldSums = new Array(fieldCount).fill(0);
    const docFreq = new Map();

    for (const tool of pool) {
      const texts = _toolFieldTexts(tool);
      const tfs = [];
      const lens = [];
      const seenInTool = new Set();
      for (let f = 0; f < fieldCount; f++) {
        const tf = new Map();
        const terms = _tokenize(texts[f]);
        lens.push(terms.length);
        fieldSums[f] += terms.length;
        for (const t of terms) {
          tf.set(t, (tf.get(t) || 0) + 1);
          if (allLookupTerms.has(t)) seenInTool.add(t);
        }
        tfs.push(tf);
      }
      for (const t of seenInTool) {
        docFreq.set(t, (docFreq.get(t) || 0) + 1);
      }
      toolTfs.push(tfs);
      toolLens.push(lens);
    }

    const avgLens = fieldSums.map((s) => s / pool.length || 1);
    const idf = new Map();
    for (const term of allLookupTerms) {
      const freq = docFreq.get(term) || 0;
      idf.set(term, Math.log(1 + (pool.length - freq + 0.5) / (freq + 0.5)));
    }

    const k1 = 1.2;
    const scored = [];
    for (let i = 0; i < pool.length; i++) {
      let rawScore = 0;
      let coveredWeight = 0;
      for (const cands of concepts) {
        let best = 0;
        let bestW = 0;
        for (const cand of cands) {
          let pseudoTf = 0;
          for (let f = 0; f < fieldCount; f++) {
            const c = toolTfs[i][f].get(cand.term);
            if (!c) continue;
            const { w, b } = _FIELDS[f];
            pseudoTf += w * (c / (1 - b + (b * toolLens[i][f]) / avgLens[f]));
          }
          if (pseudoTf <= 0) continue;
          const s = cand.w * idf.get(cand.term) * ((pseudoTf * (k1 + 1)) / (pseudoTf + k1));
          if (s > best) {
            best = s;
            bestW = cand.w;
          }
        }
        if (best > 0) {
          rawScore += best;
          coveredWeight += bestW;
        }
      }
      if (rawScore > 0) {
        const boost = concepts.length > 1 ? 1 + 0.5 * (coveredWeight / concepts.length) : 1;
        scored.push([rawScore * boost, i]);
      }
    }
    scored.sort((a, b) => b[0] - a[0] || a[1] - b[1]);
    return scored.slice(0, limit).map(([, idx]) => _toolEntry(pool[idx]));
  }

  function describeTool(name) {
    if (typeof name !== "string") throw new ToolError("describeTool() 要一个工具名");
    for (const tool of _catalogTools) {
      if (tool.name === name || _identifier(tool.name) === name) {
        const described = {
          name: _identifier(tool.name),
          description: tool.description || "",
          parameters: tool.parameters || {},
        };
        if (tool.namespace) described.namespace = tool.namespace;
        return described;
      }
    }
    return null;
  }

  function describeNamespace(name) {
    if (typeof name !== "string") throw new ToolError("describeNamespace() 要一个组名");
    for (const ns of _catalogNamespaces.values()) {
      if (!_namespaceMatches(ns, name)) continue;
      const described = { name: ns.name };
      if (ns.description) described.description = ns.description;
      if (ns.instructions) described.instructions = ns.instructions;
      described.tools = _catalogTools
        .filter((t) => t.namespace === ns.name)
        .map((t) => _identifier(t.name));
      return described;
    }
    return null;
  }

  // ---------------------------------------------------------------- api()：精简 TS 签名（照 pi v1.9.0 的 api()）
  // 参数可以是服务名（任意写法）、工具名（全名 / 服务.短名 / 短名）、{ query, namespace?, limit? }、
  // { namespace } 或任意查询字符串；多个参数的结果用空行连起来一次交回。返回字符串。
  const API_DEFAULT_LIMIT = 6;
  const API_SIGNATURE_HITS = 2;
  const API_NAMESPACE_BUDGET = 6000;
  const API_SEARCH_DESC_MAX = 600;
  const API_NOTE_MAX = 120;
  const API_SUMMARY_MAX = 200;
  const API_INSTRUCTIONS_MAX = 600;
  const API_SHORT_NAME_MAX = 5;
  const API_MAX_DEPTH = 3;
  const API_ENUM_MAX = 16;

  function _clip(text, max) {
    const chars = Array.from(text);
    return chars.length <= max ? text : chars.slice(0, max - 1).join("") + "…";
  }

  function _oneLine(text) {
    return String(text || "").replace(/\s+/g, " ").trim();
  }

  // 描述的第一句；后面还有就标 …
  function _firstSentence(text) {
    const flat = String(text || "").trim();
    if (!flat) return "";
    const para = flat.split(/\n\s*\n/)[0];
    const m = para.match(/^[\s\S]*?(?:[.!?](?=\s|$)|[。！？])/);
    let first = _oneLine(m ? m[0] : para);
    const more = _oneLine(flat).length > first.length;
    first = _clip(first, API_SUMMARY_MAX);
    return more && !first.endsWith("…") ? first + " …" : first;
  }

  function _docComment(text, indent) {
    const body = String(text || "").trim().replace(/\*\//g, "*\\/");
    if (!body) return "";
    const lines = body.split("\n");
    if (lines.length === 1) return indent + "/** " + lines[0] + " */\n";
    return indent + "/**\n" + lines.map((l) => (indent + " * " + l).trimEnd()).join("\n") + "\n" + indent + " */\n";
  }

  function _propKey(name) {
    return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(name) ? name : JSON.stringify(name);
  }

  function _resolveRef(ref, root) {
    if (typeof ref !== "string" || !ref.startsWith("#/")) return null;
    let node = root;
    for (const raw of ref.slice(2).split("/")) {
      const key = raw.replace(/~1/g, "/").replace(/~0/g, "~");
      if (!node || typeof node !== "object" || !Object.hasOwn(node, key)) return null;
      node = node[key];
    }
    return node && typeof node === "object" ? node : null;
  }

  function _paren(type) {
    return /[|&]/.test(type) && !/^[{[(]/.test(type) ? "(" + type + ")" : type;
  }

  function _union(types) {
    const uniq = [];
    for (const t of types) if (!uniq.includes(t)) uniq.push(t);
    if (uniq.includes("unknown")) return "unknown";
    return uniq.join(" | ") || "unknown";
  }

  function _literal(value) {
    return value === null || typeof value !== "object" ? JSON.stringify(value) : "unknown";
  }

  function _propNote(prop) {
    if (!prop || typeof prop !== "object") return "";
    let note = _oneLine(prop.description || prop.title || "");
    if (prop.default !== undefined) {
      let shown;
      try {
        shown = JSON.stringify(prop.default);
      } catch {
        shown = undefined;
      }
      if (shown !== undefined && shown.length <= 40) note += (note ? " " : "") + "(默认 " + shown + ")";
    }
    return _clip(note, API_NOTE_MAX);
  }

  function _mergeSchemas(a, b) {
    if (!b || typeof b !== "object") return a;
    const out = Object.assign({}, a, b);
    if (a.properties || b.properties) out.properties = Object.assign({}, a.properties || {}, b.properties || {});
    if (a.required || b.required) {
      out.required = Array.from(new Set([...(a.required || []), ...(b.required || [])]));
    }
    return out;
  }

  // JSON Schema → TypeScript 类型文本。indent 是当前行的缩进，depth 是对象 / 数组的嵌套层数。
  function _schemaType(schema, root, depth, indent, seenRefs) {
    if (schema === true || schema === undefined || schema === null) return "unknown";
    if (schema === false) return "never";
    if (typeof schema !== "object" || Array.isArray(schema)) return "unknown";
    if (typeof schema.$ref === "string") {
      if (seenRefs.has(schema.$ref) || depth > API_MAX_DEPTH) return "object";
      const target = _resolveRef(schema.$ref, root);
      if (!target) return "unknown";
      const next = new Set(seenRefs);
      next.add(schema.$ref);
      return _schemaType(target, root, depth, indent, next);
    }
    if (Object.hasOwn(schema, "const")) return _literal(schema.const);
    if (Array.isArray(schema.enum)) {
      const values = schema.enum.slice(0, API_ENUM_MAX).map(_literal);
      if (schema.enum.length > API_ENUM_MAX) values.push("…");
      return _union(values);
    }
    for (const key of ["anyOf", "oneOf"]) {
      if (Array.isArray(schema[key]) && schema[key].length) {
        const base = Object.assign({}, schema);
        delete base[key];
        delete base.description;
        const variants = schema[key].map((v) =>
          _schemaType(_mergeSchemas(base, v), root, depth, indent, seenRefs));
        return _union(variants.map(_paren));
      }
    }
    if (Array.isArray(schema.allOf) && schema.allOf.length) {
      let merged = Object.assign({}, schema);
      delete merged.allOf;
      for (const part of schema.allOf) {
        const resolved = part && typeof part.$ref === "string" ? _resolveRef(part.$ref, root) || {} : part;
        merged = _mergeSchemas(merged, resolved);
      }
      return _schemaType(merged, root, depth, indent, seenRefs);
    }
    let type = schema.type;
    if (Array.isArray(type)) {
      return _union(type.map((t) => _paren(_schemaType(Object.assign({}, schema, { type: t }), root, depth, indent, seenRefs))));
    }
    if (type === undefined) {
      if (schema.properties || schema.additionalProperties !== undefined) type = "object";
      else if (schema.items) type = "array";
    }
    switch (type) {
      case "string":
        return "string";
      case "integer":
      case "number":
        return "number";
      case "boolean":
        return "boolean";
      case "null":
        return "null";
      case "array": {
        if (depth >= API_MAX_DEPTH) return "unknown[]";
        if (Array.isArray(schema.prefixItems) || Array.isArray(schema.items)) {
          const items = schema.prefixItems || schema.items;
          return "[" + items.map((s) => _schemaType(s, root, depth + 1, indent, seenRefs)).join(", ") + "]";
        }
        return _paren(_schemaType(schema.items, root, depth + 1, indent, seenRefs)) + "[]";
      }
      case "object":
        return _objectType(schema, root, depth, indent, seenRefs);
      default:
        return "unknown";
    }
  }

  function _objectType(schema, root, depth, indent, seenRefs) {
    const props = schema.properties && typeof schema.properties === "object" ? Object.entries(schema.properties) : [];
    const extra = schema.additionalProperties;
    const extraType = extra && typeof extra === "object"
      ? _schemaType(extra, root, depth + 1, indent + "  ", seenRefs)
      : null;
    if (!props.length) {
      if (extraType) return "Record<string, " + extraType + ">";
      return extra === false ? "{}" : "Record<string, unknown>";
    }
    if (depth >= API_MAX_DEPTH) return "object";
    const required = new Set(Array.isArray(schema.required) ? schema.required : []);
    const inner = indent + "  ";
    // 必填的在前（各自保持原来的顺序）：宿主的 JSON 可能按字母排过键。
    const ordered = props.filter(([n]) => required.has(n)).concat(props.filter(([n]) => !required.has(n)));
    const fields = ordered.map(([name, prop]) => ({
      key: _propKey(name) + (required.has(name) ? "" : "?"),
      type: _schemaType(prop, root, depth + 1, inner, seenRefs),
      note: _propNote(prop),
    }));
    if (extraType) fields.push({ key: "[key: string]", type: extraType, note: "" });
    const inline = "{ " + fields.map((f) => f.key + ": " + f.type).join("; ") + " }";
    if (!fields.some((f) => f.note) && !inline.includes("\n") && inline.length <= 72) return inline;
    const lines = fields.map((f) =>
      (f.note ? inner + "/** " + f.note.replace(/\*\//g, "*\\/") + " */\n" : "") + inner + f.key + ": " + f.type + ";");
    return "{\n" + lines.join("\n") + "\n" + indent + "}";
  }

  // 一个工具的调用签名：tools.<名>(args: {...})；没有参数时是 tools.<名>()。
  function _signature(tool) {
    const schema = tool.parameters && typeof tool.parameters === "object" ? tool.parameters : {};
    const ident = _identifier(tool.name);
    const props = schema.properties && typeof schema.properties === "object" ? Object.keys(schema.properties) : [];
    const extra = schema.additionalProperties;
    if (!props.length && !(extra && typeof extra === "object") && !schema.anyOf && !schema.oneOf && !schema.allOf && !schema.$ref) {
      return "tools." + ident + "()";
    }
    const type = _schemaType(schema, schema, 0, "", new Set());
    const optional = !(Array.isArray(schema.required) && schema.required.length);
    return "tools." + ident + "(args" + (optional ? "?" : "") + ": " + type + ")";
  }

  // mode：full = 完整描述；brief = 第一句；hit = 600 字以内整段，更长取第一句。
  function _renderTool(tool, mode) {
    const desc = String(tool.description || "").trim();
    let doc;
    if (mode === "full") doc = desc;
    else if (mode === "hit" && Array.from(desc).length <= API_SEARCH_DESC_MAX) doc = desc;
    else doc = _firstSentence(desc);
    return _docComment(doc, "") + _signature(tool);
  }

  function _toolLine(tool) {
    const first = _firstSentence(tool.description);
    return "tools." + _identifier(tool.name) + (first ? " — " + first : "");
  }

  function _nsKey(text) {
    return String(text).toLowerCase().replace(/^mcp__?/, "").replace(/[\s_\-.]/g, "");
  }

  function _findNamespace(query) {
    if (typeof query !== "string" || !query.trim()) return null;
    for (const ns of _catalogNamespaces.values()) if (_namespaceMatches(ns, query)) return ns;
    const key = _nsKey(query.trim());
    if (!key) return null;
    for (const ns of _catalogNamespaces.values()) {
      if (_nsKey(ns.name) === key || (ns.server && _nsKey(ns.server) === key)) return ns;
    }
    return null;
  }

  function _toolsOf(ns) {
    return _catalogTools.filter((t) => t.namespace === ns.name);
  }

  // 工具在服务里的短名：mcp__github__get_me → get_me。
  function _shortName(tool) {
    const ns = _namespaceOf(tool);
    if (ns && tool.name.startsWith(ns.name + "__")) return tool.name.slice(ns.name.length + 2);
    const cut = tool.name.lastIndexOf("__");
    return cut >= 0 ? tool.name.slice(cut + 2) : tool.name;
  }

  // 按名字找工具：全名（原名 / 标识符，大小写与 -_ 不敏感）、服务.短名、服务__短名、短名（同名最多 5 个）。
  function _findTools(query) {
    const q = query.trim();
    if (!q || /\s/.test(q)) return [];
    const exact = _catalogTools.filter((t) => t.name === q || _identifier(t.name) === q);
    if (exact.length) return exact.slice(0, 1);
    const loose = _compact(_identifier(q));
    const full = _catalogTools.filter((t) => _compact(_identifier(t.name)) === loose);
    if (full.length) return full.slice(0, 1);
    const dot = q.lastIndexOf(".");
    if (dot > 0) {
      const ns = _findNamespace(q.slice(0, dot));
      const short = _compact(q.slice(dot + 1));
      if (ns) {
        const hit = _toolsOf(ns).filter((t) => _compact(_shortName(t)) === short);
        if (hit.length) return hit.slice(0, 1);
      }
    }
    const prefixed = _compact(_identifier("mcp__" + q));
    const withPrefix = _catalogTools.filter((t) => _compact(_identifier(t.name)) === prefixed);
    if (withPrefix.length) return withPrefix.slice(0, 1);
    return _catalogTools.filter((t) => t.namespace && _compact(_shortName(t)) === loose).slice(0, API_SHORT_NAME_MAX);
  }

  function _nsSummary(ns) {
    return _oneLine(ns.description || "") || _oneLine(String(ns.instructions || "").trim().split("\n")[0]);
  }

  function _nsHeader(ns, count) {
    const summary = _nsSummary(ns);
    const ident = _identifier(ns.name);
    const serverShown = ns.server && ns.server !== ident.replace(/^mcp__/, "");
    let head = "// " + ident + (serverShown ? "（服务器 " + ns.server + "）" : "");
    head += (summary ? "：" + _clip(summary, API_SUMMARY_MAX) : "") + "，" + count + " 个工具";
    let instructions = String(ns.instructions || "").trim();
    // 摘要取的就是 instructions 第一行时，不再重复它。
    if (!_oneLine(ns.description || "") && instructions) instructions = instructions.split("\n").slice(1).join("\n").trim();
    if (instructions) {
      const shown = _clip(instructions, API_INSTRUCTIONS_MAX);
      head += "\n" + shown.split("\n").map((l) => "// " + l).join("\n");
      if (shown !== instructions) head += "\n// （instructions 全文：describeNamespace(\"" + ident + "\").instructions）";
    }
    return head;
  }

  // 整个服务：所有工具的签名；超过 API_NAMESPACE_BUDGET 就只列名字。fits = 签名版本没超预算。
  function _renderNamespace(ns) {
    const tools = _toolsOf(ns);
    const head = _nsHeader(ns, tools.length);
    if (!tools.length) return { text: head + "\n// 这个服务现在没有能调的工具", fits: true };
    const full = head + "\n" + tools.map((t) => _renderTool(t, "brief")).join("\n");
    if (full.length <= API_NAMESPACE_BUDGET) return { text: full, fits: true };
    let body = tools.map(_toolLine).join("\n");
    if (head.length + body.length > API_NAMESPACE_BUDGET) body = tools.map((t) => "tools." + _identifier(t.name)).join("\n");
    const hint = "// 签名太长（" + full.length + " 字符），只列工具名；用 api(\"工具名\") 或 api({ query, namespace: \"" +
      _identifier(ns.name) + "\" }) 看签名";
    return { text: head + "\n" + hint + "\n" + body, fits: false };
  }

  function _renderHits(hits, label) {
    const out = [label];
    hits.forEach((entry, i) => {
      const tool = _catalogTools.find((t) => _identifier(t.name) === entry.name);
      if (!tool) return;
      out.push(i < API_SIGNATURE_HITS ? _renderTool(tool, "hit") : _toolLine(tool));
    });
    return out.join("\n");
  }

  function _servicesLine() {
    const names = Array.from(_catalogNamespaces.keys()).map(_identifier);
    return names.length ? "已接入的服务：" + names.join("、") : "现在没有接入外部服务";
  }

  function _apiOverview() {
    const lines = ["// api(\"服务名\") 看签名，api({ query }) 按功能搜"];
    for (const ns of _catalogNamespaces.values()) {
      const summary = _nsSummary(ns);
      lines.push(_identifier(ns.name) + (summary ? " — " + _clip(summary, API_SUMMARY_MAX) : "") + "（" + _toolsOf(ns).length + " 个工具）");
    }
    const loose = _catalogTools.filter((t) => !t.namespace).map((t) => _identifier(t.name));
    if (loose.length) lines.push("内置：" + loose.join("、"));
    if (lines.length === 1) lines.push(_servicesLine());
    return lines.join("\n");
  }

  function _apiSearch(query, namespace, limit) {
    let ns = null;
    if (namespace !== undefined && namespace !== null) {
      if (typeof namespace !== "string") throw new ToolError("api() 的 namespace 要是字符串");
      ns = _findNamespace(namespace);
      if (!ns) return "// 没有叫 " + namespace + " 的服务；" + _servicesLine();
      const whole = _renderNamespace(ns);
      if (whole.fits) return whole.text;
    }
    const hits = searchTools(query, limit, ns ? ns.name : null);
    if (!hits.length) {
      return "// 没有和「" + query + "」相关的工具" + (ns ? "（在 " + _identifier(ns.name) + " 里）" : "") + "；" + _servicesLine();
    }
    return _renderHits(hits, "// 「" + query + "」最相关的 " + hits.length + " 个" + (ns ? "（" + _identifier(ns.name) + "）" : ""));
  }

  function _apiOne(arg) {
    if (typeof arg === "string") {
      const q = arg.trim();
      if (!q) return _apiOverview();
      const tools = _findTools(q);
      if (tools.length === 1) {
        const tool = tools[0];
        const ns = _namespaceOf(tool);
        return (ns ? "// " + _identifier(ns.name) + "\n" : "") + _renderTool(tool, "full");
      }
      const ns = _findNamespace(q);
      if (ns) return _renderNamespace(ns).text;
      if (tools.length > 1) {
        return "// 叫 " + q + " 的工具有 " + tools.length + " 个\n" + tools.map((t) => _renderTool(t, "full")).join("\n");
      }
      const hits = searchTools(q, API_DEFAULT_LIMIT, null);
      const nameLike = /^[A-Za-z0-9_$.\-]+$/.test(q);
      if (!hits.length) {
        const close = nameLike ? _closestTools(_catalogTools.map((t) => t.name), q) : [];
        return "// 没有叫 " + q + " 的服务或工具，也搜不到相关的" +
          (close.length ? "；最接近的是 " + close.join("、") : "") + "；" + _servicesLine();
      }
      const label = nameLike
        ? "// 没有叫 " + q + " 的服务或工具，下面是按它搜到的 " + hits.length + " 个"
        : "// 「" + q + "」最相关的 " + hits.length + " 个";
      return _renderHits(hits, label);
    }
    if (arg && typeof arg === "object" && !Array.isArray(arg)) {
      const { query, namespace, limit } = arg;
      if (query === undefined || query === null || query === "") {
        if (typeof namespace !== "string") throw new ToolError("api({ ... }) 要有 query 或 namespace");
        const ns = _findNamespace(namespace);
        return ns ? _renderNamespace(ns).text : "// 没有叫 " + namespace + " 的服务；" + _servicesLine();
      }
      if (typeof query !== "string") throw new ToolError("api() 的 query 要是字符串");
      const n = limit === undefined || limit === null ? API_DEFAULT_LIMIT : limit;
      if (!Number.isInteger(n) || n <= 0) throw new ToolError("api() 的 limit 要是正整数");
      return _apiSearch(query, namespace, n);
    }
    throw new ToolError("api() 的参数要是字符串（服务名、工具名或要找的功能）或 { query, namespace?, limit? }");
  }

  // 查工具：返回精简 TypeScript 声明文本（字符串）。一次可以传多个参数，结果用空行连起来。
  function api(...args) {
    if (!args.length) return _apiOverview();
    return args.map(_apiOne).join("\n\n");
  }

  // ---------------------------------------------------------------- store / load
  // 同一会话跨脚本保存的小状态（照 pi codemode）：键 → JSON 文本。store / load 同步；写入经 __store
  // 交给宿主记下，脚本成功结束时宿主才提交，失败、被停、被打断的一个都不提交。字数按 JS 字符串长度
  // （UTF-16）算，键也算进合计。
  const STORE_VALUE_MAX = 262144;
  const STORE_TOTAL_MAX = 1048576;
  const STORE_HINT = "store 只放 ID、摘要这类小状态；大数据留在变量里或用工具写进文件";
  const _stored = new Map();
  let _storedChars = 0;

  function _storeKey(name, key) {
    if (typeof key !== "string") throw new TypeError(name + "() 的 key 要是字符串");
  }

  function store(key, value) {
    _storeKey("store", key);
    const previous = _stored.has(key) ? key.length + _stored.get(key).length : 0;
    if (value === undefined) {
      __store(key);
      _stored.delete(key);
      _storedChars -= previous;
      return;
    }
    let json;
    try {
      json = JSON.stringify(value);
    } catch (e) {
      throw new TypeError("store(" + JSON.stringify(key) + ") 的值不能序列化成 JSON：" + (e && e.message ? e.message : String(e)));
    }
    if (json === undefined) {
      throw new TypeError("store(" + JSON.stringify(key) + ") 的值不能序列化成 JSON（函数、Symbol 之类）；函数请存源码字符串，取出来用 eval");
    }
    if (json.length > STORE_VALUE_MAX) {
      throw new RangeError(
        "store(" + JSON.stringify(key) + ") 的值有 " + json.length + " 个字符的 JSON，超过单值上限 " + STORE_VALUE_MAX + "。" + STORE_HINT,
      );
    }
    const next = _storedChars - previous + key.length + json.length;
    if (next > STORE_TOTAL_MAX) {
      throw new RangeError(
        "store 满了：写入后键和值合计会超过 " + STORE_TOTAL_MAX + " 个字符；用 store(key, undefined) 删掉不要的键。" + STORE_HINT,
      );
    }
    __store(key, json);
    _stored.set(key, json);
    _storedChars = next;
  }

  // 返回副本：改它不动 store。
  function load(key) {
    _storeKey("load", key);
    const json = _stored.get(key);
    return json === undefined ? undefined : JSON.parse(json);
  }

  function _initStore(initial) {
    if (!initial || typeof initial !== "object") return;
    for (const key of Object.keys(initial)) {
      const json = initial[key];
      if (typeof json !== "string") continue;
      _stored.set(key, json);
      _storedChars += key.length + json.length;
    }
  }

  // 每次运行由宿主调用一次：按本次能力面绑定 `TOOLS`、`tools` 与 `ALL_TOOLS`，随后抹掉自身。
  function __initRuntime(toolList, catalog, storeInit) {
    _initStore(storeInit);
    const names = Array.isArray(toolList) ? toolList : [];
    const target = Object.create(null);
    const aliases = Object.create(null);
    for (const raw of names) {
      const fn = _bindTool(raw);
      const ident = raw.replace(/-/g, "_");
      target[ident] = fn;
      if (raw !== ident) aliases[raw] = fn;
    }
    Object.freeze(target);
    Object.freeze(aliases);

    const toolsProxy = new Proxy(target, {
      get(t, prop) {
        if (typeof prop === "symbol") return undefined;
        if (Object.hasOwn(t, prop)) return t[prop];
        if (Object.hasOwn(aliases, prop)) return aliases[prop];
        if (_IGNORED_PROPS.has(prop)) return undefined;
        const close = _closestTools(names, prop);
        const hint = close.length
          ? `没有叫 ${prop} 的工具，最接近的是 ${close.join("、")}；能调的名字见 TOOLS。`
          : `没有叫 ${prop} 的工具；能调的名字见 TOOLS。`;
        return async function unknownTool() {
          throw new ToolError(hint);
        };
      },
      has(t, prop) {
        return typeof prop === "string" && (Object.hasOwn(t, prop) || Object.hasOwn(aliases, prop));
      },
    });

    _catalogTools = Array.isArray(catalog?.tools) ? catalog.tools : [];
    _catalogNamespaces = new Map();
    for (const ns of Array.isArray(catalog?.namespaces) ? catalog.namespaces : []) {
      _catalogNamespaces.set(ns.name, ns);
    }

    // 入口：`$` 是 tools.bash，`read` / `edit` 是同名工具的短写。缺哪个工具，调用时才抛。
    const entry = (name) => {
      if (!Object.hasOwn(target, name)) {
        return async function missing() {
          throw new ToolError("这次运行没有 " + name + " 工具");
        };
      }
      return target[name];
    };
    const bash = entry("bash");
    const readTool = entry("read");
    const editTool = entry("edit");

    // 插值的值按 shell 单词转义（数组逐项转义后用空格连起来）；模板里的反斜杠原样交给 shell。
    function _quote(value) {
      if (Array.isArray(value)) return value.map(_quote).join(" ");
      const text = String(value);
      return text === "" ? "''" : "'" + text.replace(/'/g, "'\\''") + "'";
    }

    function $(strings, ...values) {
      if (!Array.isArray(strings) || !Array.isArray(strings.raw)) {
        throw new ToolError("$ 要写成模板字符串：$`命令`");
      }
      let command = strings.raw[0];
      for (let i = 0; i < values.length; i++) {
        command += _quote(values[i]) + strings.raw[i + 1];
      }
      return bash({ command });
    }

    function read(path, options) {
      if (typeof path === "string") return readTool({ ...(options || {}), path });
      return readTool(path);
    }

    function edit(args) {
      return editTool(args);
    }

    const frozenNames = Object.freeze(names.slice());
    const allTools = Object.freeze(_catalogTools.map(_toolEntry));

    Object.defineProperties(globalThis, {
      TOOLS: { value: frozenNames, enumerable: true, writable: false, configurable: false },
      tools: { value: toolsProxy, enumerable: true, writable: false, configurable: false },
      ALL_TOOLS: { value: allTools, enumerable: true, writable: false, configurable: false },
      $: { value: $, enumerable: false, writable: false, configurable: false },
      read: { value: read, enumerable: false, writable: false, configurable: false },
      edit: { value: edit, enumerable: false, writable: false, configurable: false },
    });
    delete globalThis.__initRuntime;
  }

  Object.defineProperties(globalThis, {
    ToolError: { value: ToolError, enumerable: false, writable: false, configurable: false },
    text: { value: text, enumerable: false, writable: false, configurable: false },
    console: { value: console, enumerable: true, writable: false, configurable: false },
    searchTools: { value: searchTools, enumerable: false, writable: false, configurable: false },
    describeTool: { value: describeTool, enumerable: false, writable: false, configurable: false },
    describeNamespace: { value: describeNamespace, enumerable: false, writable: false, configurable: false },
    api: { value: api, enumerable: false, writable: false, configurable: false },
    store: { value: store, enumerable: false, writable: false, configurable: false },
    load: { value: load, enumerable: false, writable: false, configurable: false },
    search_tools: { value: searchTools, enumerable: false, writable: false, configurable: false },
    describe_tool: { value: describeTool, enumerable: false, writable: false, configurable: false },
    describe_namespace: { value: describeNamespace, enumerable: false, writable: false, configurable: false },
    __initRuntime: { value: __initRuntime, enumerable: false, writable: false, configurable: true },
  });
})();
