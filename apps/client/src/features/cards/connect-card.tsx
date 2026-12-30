import { invalidateCards } from "@komo/api";
import type { ConnectCard as Content } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { useMcpLogin } from "@/features/settings/use-mcp-login";
import { errorReason } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { CardShell } from "./card-shell";
import { useCardAction } from "./use-card-action";

export function ConnectCard({ id, card }: { id: string; card: Content }) {
  const { busy, fail, act } = useCardAction(id);
  const login = useMcpLogin();
  const queryClient = useQueryClient();
  const [loginFail, setLoginFail] = useState("");
  const server = login.mcp.data?.servers.find((s) => s.name === card.server);
  const connected = server?.state === "connected";
  useEffect(() => {
    if (connected) void invalidateCards(queryClient);
  }, [connected, queryClient]);
  const connect = async () => {
    setLoginFail("");
    try {
      await login.start(card.server, server?.state ?? "needs_auth");
    } catch (error) {
      setLoginFail(m.mcp_login_failed({ message: errorReason(error) }));
    }
  };
  return (
    <CardShell label={card.title} busy={busy} fail={fail || loginFail}>
      <p className="m-0 flex items-center gap-2.5 text-read leading-6 font-semibold text-text">
        <Icon name="plug" className="size-4.5 shrink-0 text-muted" />
        <span className="min-w-0 [overflow-wrap:anywhere]">{card.title}</span>
      </p>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <Button variant="primary" className="narrow:h-11" disabled={busy || !login.mcp.data || !!login.waiting} onClick={() => void connect()}>
          {m.card_connect()}
        </Button>
        <Button className="bg-transparent text-muted shadow-none narrow:h-11" disabled={busy} onClick={() => void act({ choice: "no" })}>
          {m.card_connect_later()}
        </Button>
      </div>
      {login.waiting && <p className="mt-2 mb-0 text-label leading-5 text-muted">{m.mcp_login_waiting()}</p>}
      {login.link && (
        <p className="mt-2 mb-0 text-label leading-5">
          <a href={login.link.url} target="_blank" rel="noopener noreferrer" className="text-text underline underline-offset-3">
            {m.card_connect_open()}
          </a>
        </p>
      )}
    </CardShell>
  );
}
