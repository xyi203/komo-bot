import type { ComponentProps } from "react";
import { m } from "@/paraglide/messages.js";
import { TextInput } from "./controls";

/** 填密钥的一格：不显示内容。单行输入框会吃掉换行，私钥文件这种多行的由粘贴原样收下。 */
export function SecretInput({ value, onChange, ...props }: { value: string; onChange: (value: string) => void } & Omit<ComponentProps<"input">, "value" | "onChange" | "type">) {
  return (
    <TextInput
      type="password"
      autoComplete="new-password"
      autoCapitalize="none"
      spellCheck={false}
      placeholder={m.vault_value_paste()}
      value={value}
      onChange={(event) => onChange(event.target.value)}
      onPaste={(event) => {
        const text = event.clipboardData.getData("text");
        if (!text.trim().includes("\n")) return;
        event.preventDefault();
        onChange(text);
      }}
      {...props}
    />
  );
}
