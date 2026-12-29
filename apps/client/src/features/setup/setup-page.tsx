import { fetchProviderModels, putProvider } from "@komo/api";
import type { ConfigModelsResponse } from "@komo/protocol";
import { useId, useState, type FormEvent } from "react";
import { DEFAULT_LOOK } from "@/features/bots/face";
import { FaceSvg } from "@/features/bots/face-svg";
import { Button } from "@/components/ui/button";
import { Field, FormError, NativeSelect, TextButton, TextInput } from "@/features/settings/controls";
import { PRESETS } from "@/features/settings/models/defs";
import { editErrorText, useConfigEdit } from "@/features/settings/use-config-edit";
import { m } from "@/paraglide/messages.js";
import { defaultModel, setupRequest } from "./setup";

const CUSTOM = "custom";

/**
 * 第一次打开（docs/web.md §15）：选一家模型服务、填密钥、确认模型，就能开始聊。
 * 点「下一步」拿这把密钥去取模型列表，取得到就说明密钥能用；取不到写出原因，也可以自己填模型 ID。
 */
export function SetupPage({ config }: { config: ConfigModelsResponse }) {
  const uid = useId();
  const [picked, setPicked] = useState(PRESETS[0]!.key);
  const [baseUrl, setBaseUrl] = useState("");
  const [key, setKey] = useState("");
  const [models, setModels] = useState<string[] | null>(null);
  const [model, setModel] = useState("");
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const edit = useConfigEdit();
  const preset = PRESETS.find((item) => item.key === picked);
  const endpoint = preset ?? { id: CUSTOM, label: m.setup_custom(), base_url: baseUrl, api_backend: "chat_completions", env_key: "CUSTOM_API_KEY", prefer: [] };

  // 换了服务商、地址或密钥，之前取到的模型就不算数了
  const reset = () => {
    setModels(null);
    setModel("");
    setError("");
    edit.setFailure(null);
  };

  const check = async () => {
    setChecking(true);
    setError("");
    try {
      const { models: ids } = await fetchProviderModels({ base_url: endpoint.base_url, api_backend: endpoint.api_backend, api_key: key.trim() });
      setModels(ids);
      setModel(defaultModel(ids, endpoint.prefer));
    } catch (failure) {
      const text = editErrorText(failure);
      // 密钥被拒绝：让人改密钥就好；别的失败（有的服务不给模型列表）可以自己填模型 ID
      const rejected = /\b40[13]\b/.test(text);
      setError(rejected ? m.setup_key_rejected() : text);
      if (!rejected) setModels([]);
    }
    setChecking(false);
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!models) {
      void check();
      return;
    }
    const request = setupRequest(config, { id: endpoint.id, name: endpoint.label, base_url: endpoint.base_url, api_backend: endpoint.api_backend, env_key: endpoint.env_key, api_key: key, model });
    // 写成之后 `needsSetup` 变假，外壳自己换成对话
    if (request) void edit.run("setup", (version) => putProvider(request.id, version, request.body), m.models_done_provider_saved({ id: endpoint.label }));
  };

  const busy = checking || edit.busy !== "";
  const failure = error || edit.failure?.text || (edit.notice?.bad ? edit.notice.text : "");
  return (
    <main className="h-full min-h-dvh overflow-y-auto bg-surface px-5 pt-[max(3rem,env(safe-area-inset-top))] pb-10">
      <form onSubmit={submit} className="mx-auto w-full max-w-md">
        <div className="flex flex-col items-center text-center">
          <FaceSvg look={DEFAULT_LOOK} className="size-20" />
          <h1 className="mt-5 mb-0 text-page-title font-semibold">{m.setup_title()}</h1>
          <p className="mt-2 mb-0 text-read text-balance text-muted">{m.setup_body()}</p>
        </div>

        <div role="radiogroup" aria-label={m.setup_provider()} className="mt-8 overflow-hidden rounded-card bg-card px-5 shadow-ring">
          {[...PRESETS.map((item) => ({ key: item.key, label: item.label })), { key: CUSTOM, label: m.setup_custom() }].map((item) => (
            <label key={item.key} className="flex min-h-12 cursor-pointer items-center gap-3 border-b border-rule text-read last:border-b-0">
              <span className="min-w-0 flex-1">{item.label}</span>
              <input
                type="radio"
                name={`${uid}-provider`}
                checked={picked === item.key}
                disabled={busy}
                onChange={() => {
                  setPicked(item.key);
                  reset();
                }}
                className="size-4 accent-text"
              />
            </label>
          ))}
        </div>

        <div className="mt-5 grid gap-4">
          {!preset && (
            <Field label={m.models_base_url()} htmlFor={`${uid}-url`}>
              <TextInput id={`${uid}-url`} required type="url" value={baseUrl} onChange={(event) => { setBaseUrl(event.target.value); reset(); }} placeholder="https://gateway.example/v1" />
            </Field>
          )}
          <Field label={m.models_api_key()} htmlFor={`${uid}-key`} hint={m.setup_key_hint()}>
            <TextInput id={`${uid}-key`} required type="password" autoComplete="off" value={key} onChange={(event) => { setKey(event.target.value); reset(); }} placeholder={m.models_api_key_enter()} />
          </Field>
          {models && (
            <Field label={m.setup_model()} htmlFor={`${uid}-model`}>
              {models.length > 0 ? (
                <NativeSelect id={`${uid}-model`} value={model} onChange={(event) => setModel(event.target.value)}>
                  {models.map((id) => (
                    <option key={id} value={id}>
                      {id}
                    </option>
                  ))}
                </NativeSelect>
              ) : (
                <TextInput id={`${uid}-model`} required value={model} onChange={(event) => setModel(event.target.value)} placeholder={m.models_model_id()} />
              )}
            </Field>
          )}
          {failure && <FormError className="mt-0">{failure}</FormError>}
          <Button type="submit" variant="primary" disabled={busy || !key.trim() || (!!models && !model.trim())} className="h-11 w-full justify-center">
            {busy ? m.setup_checking() : models ? m.setup_start() : m.setup_next()}
          </Button>
          {error && models?.length === 0 && (
            <TextButton type="button" quiet onClick={() => void check()} className="justify-self-center">
              {m.setup_retry()}
            </TextButton>
          )}
        </div>
      </form>
    </main>
  );
}
