import { useAuthMe } from "@komo/api";
import type { AuthProviderView } from "@komo/protocol";
import type { ReactNode } from "react";
import { Logo } from "@/components/logo";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages.js";

/**
 * 登录守卫（docs/web.md §19）：启动时取 `/auth/me`。
 * - 已登录（含本机令牌）：放行。
 * - 取不到（连不上、旧 Gateway 没有这个接口）：也放行，各页自己的「连不上」提示会说话。
 * - 未登录：配了 OIDC 就是登录页，没配就是说明页。
 * 不自动跳转登录：登录失败时会来回循环，按钮由人点。
 */
export function AuthGate({ children }: { children: ReactNode }) {
  const me = useAuthMe();
  if (me.isPending) return <div aria-busy="true" className="min-h-dvh bg-surface" />;
  if (me.isError || me.data.authenticated) return <>{children}</>;
  return me.data.oidc_configured ? <LoginPage providers={me.data.providers ?? []} /> : <NotConfigured onRecheck={() => void me.refetch()} />;
}

function Centered({ title, body, children }: { title: string; body: string; children?: ReactNode }) {
  return (
    <main className="grid min-h-dvh place-items-center bg-surface px-6 py-10">
      <div className="flex w-full max-w-sm flex-col items-center gap-3 text-center">
        <Logo className="size-12" />
        <h1 className="mt-2 text-dialog-title font-semibold">{title}</h1>
        <p className="text-read text-muted [overflow-wrap:anywhere]">{body}</p>
        {children && <div className="mt-3 flex w-full flex-col items-center gap-2">{children}</div>}
      </div>
    </main>
  );
}

/** 手机 App 认得 `/auth/login` 这个跳转，会改到系统浏览器里打开（Google 不许在 App 的网页里登录）。 */
function LoginPage({ providers }: { providers: AuthProviderView[] }) {
  const login = (provider?: string) => {
    // `next` 只带路径与查询串（Gateway 只收站内的 `/路径`）。
    const query = new URLSearchParams({ next: location.pathname + location.search });
    if (provider) query.set("provider", provider);
    location.assign(`/auth/login?${query}`);
  };
  return (
    <Centered title={m.login_title()} body={m.login_body()}>
      {/* 刚失效时还不知道有哪几家，旧 Gateway 也不说：给一个不带名字的。 */}
      {providers.length === 0 ? (
        <Button variant="primary" onClick={() => login()}>
          {m.login_button()}
        </Button>
      ) : (
        providers.map(({ id, name }) => (
          <Button key={id} variant="primary" className="w-full max-w-64" onClick={() => login(id)}>
            {m.login_with({ name })}
          </Button>
        ))
      )}
    </Centered>
  );
}

function NotConfigured({ onRecheck }: { onRecheck: () => void }) {
  return (
    <Centered title={m.login_unconfigured_title()} body={m.login_unconfigured_body()}>
      <Button onClick={onRecheck}>{m.login_recheck()}</Button>
    </Centered>
  );
}
