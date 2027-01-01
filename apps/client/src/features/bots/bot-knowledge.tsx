import { keys, putBotRules, useBotRules, useBotSkills, useSkills } from "@komo/api";
import type { BotDetail, BotSkill, DocumentView } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent } from "@/components/ui/dialog";
import { serverText } from "@/features/items/model";
import { Switch, TextInput } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { References } from "./bot-references";
import { SkillForm } from "./bot-skill-form";
import { AboutGroup, DeskAction, DeskDialogHead, DeskGroup, DeskIcon, deskLink, deskNone, DeskRow, deskTextarea } from "./desktop-parts";
import { toggled } from "./panel-abilities";
import { useSaveBot } from "./use-save-bot";

/** 电脑的设置页第二个标签：它能用的技能、参考资料、简介、规则（`SOUL.md`）。 */
export function Knowledge({ detail }: { detail: BotDetail }) {
  return (
    <>
      <Skills detail={detail} />
      <References id={detail.id} />
      <AboutGroup id={detail.id} title={m.bot_about()} icon="file" />
      <Rules id={detail.id} />
    </>
  );
}

/**
 * 技能：只给它的一个一行，点开就能改；共用的常有上百个，一行写开着几个，点开在弹窗里单独给它开关（全局关着的不列）。
 * 同名时它用自己的那份。
 */
function Skills({ detail }: { detail: BotDetail }) {
  const [open, setOpen] = useState(false);
  // 正在写的那个；`"new"` 是新建
  const [editing, setEditing] = useState<BotSkill | "new">();
  const own = useBotSkills(detail.id);
  const skills = useSkills();
  const mine = own.data?.skills ?? [];
  const all = skills.data?.skills.filter((skill) => skill.enabled) ?? [];
  const on = all.filter((skill) => !detail.skills_off.includes(skill.name)).length;
  const error = own.error ?? skills.error;
  return (
    <DeskGroup title={m.connect_tab_skills()} action={own.data && <DeskAction onClick={() => setEditing("new")}>{m.bot_skill_add()}</DeskAction>}>
      {mine.map((skill) => (
        <button key={skill.name} type="button" onClick={() => setEditing(skill)} className={deskLink}>
          <DeskIcon name="book" />
          <span className="min-w-0 flex-1">
            <span className="block [overflow-wrap:anywhere]">{skill.name}</span>
            <span className="line-clamp-2 text-label leading-4.5 text-muted">{skill.description}</span>
          </span>
        </button>
      ))}
      {all.length > 0 && (
        <button type="button" onClick={() => setOpen(true)} className={deskLink}>
          <DeskIcon name="layers" />
          <span className="min-w-0 flex-1">
            <span className="block">{m.bot_skills_shared()}</span>
            <span className="block text-label leading-4.5 text-muted">{m.bot_skills_count({ on, total: all.length })}</span>
          </span>
          <Icon name="right" className="size-4 text-faint" />
        </button>
      )}
      {error ? (
        <p className={deskNone}>{m.connect_skills_load_error({ message: errorText(error) })}</p>
      ) : (
        !mine.length && !all.length && <p className={deskNone}>{own.data && skills.data ? m.connect_skills_none() : m.sessions_loading()}</p>
      )}
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent aria-describedby={undefined} className="flex h-[min(720px,calc(100dvh-64px))] w-[min(640px,calc(100vw-32px))] flex-col">
          <SkillList detail={detail} all={all} />
        </DialogContent>
      </Dialog>
      <Dialog open={!!editing} onOpenChange={(next) => !next && setEditing(undefined)}>
        <DialogContent aria-describedby={undefined} className="w-[min(640px,calc(100vw-32px))] p-4">
          {editing && <SkillForm id={detail.id} skill={editing === "new" ? undefined : editing} onClose={() => setEditing(undefined)} />}
        </DialogContent>
      </Dialog>
    </DeskGroup>
  );
}

function SkillList({ detail, all }: { detail: BotDetail; all: readonly { name: string; description: string }[] }) {
  const { busy, save } = useSaveBot(detail.id);
  const [query, setQuery] = useState("");
  const wanted = query.trim().toLowerCase();
  const found = all.filter((skill) => `${skill.name} ${skill.description}`.toLowerCase().includes(wanted));
  return (
    <>
      <div className="px-4 pt-4">
        <DeskDialogHead title={m.bot_skills_manage()} />
        <TextInput type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder={m.bot_skills_search()} aria-label={m.bot_skills_search()} className="my-3 w-full" />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pb-4">
        {found.map((skill) => (
          <DeskRow key={skill.name} title={skill.name} desc={skill.description && <span className="line-clamp-2">{skill.description}</span>}>
            <Switch checked={!detail.skills_off.includes(skill.name)} disabled={busy} label={skill.name} onChange={(on) => void save({ skills_off: toggled(detail.skills_off, skill.name, on) })} />
          </DeskRow>
        ))}
        {!found.length && <p className={deskNone}>{m.app_tools_none()}</p>}
      </div>
    </>
  );
}

/** 规则：它是谁、怎么做事，就是这个 bot 的 `SOUL.md`，下一轮起生效。它自己也会改这份。 */
function Rules({ id }: { id: string }) {
  const [open, setOpen] = useState(false);
  const rules = useBotRules(id);
  const text = rules.data?.content.trim();
  return (
    <DeskGroup title={m.bot_rules()} action={rules.data && <DeskAction onClick={() => setOpen(true)}>{text ? m.bot_edit() : m.bot_rules_add()}</DeskAction>}>
      {text ? (
        <button type="button" onClick={() => setOpen(true)} className={deskLink}>
          <DeskIcon name="list" />
          <span className="line-clamp-3 min-w-0 flex-1 whitespace-pre-line [overflow-wrap:anywhere]">{text}</span>
        </button>
      ) : (
        <p className={deskNone}>{rules.isError ? errorText(rules.error) : rules.data ? m.bot_rules_none() : m.sessions_loading()}</p>
      )}
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent aria-describedby={undefined} className="w-[min(640px,calc(100vw-32px))] p-4">
          {rules.data && <RulesForm id={id} opened={rules.data} onClose={() => setOpen(false)} />}
        </DialogContent>
      </Dialog>
    </DeskGroup>
  );
}

function RulesForm({ id, opened, onClose }: { id: string; opened: DocumentView; onClose: () => void }) {
  const queryClient = useQueryClient();
  // 记住打开时那一版：编辑期间它自己改过，存的时候后端会拒绝，不会盖掉
  const [base] = useState(opened);
  const [text, setText] = useState(base.content);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const save = async () => {
    setBusy(true);
    setFail("");
    try {
      await putBotRules(queryClient, id, { text, expected: base.revision });
      onClose();
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
      setBusy(false);
      // 被改过才存不上的，重新打开时要看到新的那一版
      void queryClient.invalidateQueries({ queryKey: keys.botRules(id) });
    }
  };
  return (
    <>
      <DeskDialogHead title={m.bot_rules()} />
      <p className="mt-1 mb-3 text-label text-muted">{m.bot_rules_hint()}</p>
      <textarea
        autoFocus
        aria-label={m.bot_rules()}
        value={text}
        onChange={(event) => setText(event.target.value)}
        className={cn(deskTextarea, "h-80")}
      />
      {fail && <p role="alert" className="mt-2.5 mb-0 text-label text-negative">{fail}</p>}
      <div className="mt-4 flex justify-end gap-2">
        <Button onClick={onClose}>{m.cancel()}</Button>
        <Button variant="primary" disabled={busy || !text.trim() || text === base.content} onClick={() => void save()}>
          {m.bot_panel_done()}
        </Button>
      </div>
    </>
  );
}
