import type { ReactNode } from "react";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { COLOR_NAMES, COLORS, FACES, type Color, type Face, type Look } from "./face";
import { FaceSvg } from "./face-svg";

const faceName: Record<Face, () => string> = {
  bubble: m.face_bubble,
  bug: m.face_bug,
  star: m.face_star,
  boat: m.face_boat,
  books: m.face_books,
  egg: m.face_egg,
  cat: m.face_cat,
  ghost: m.face_ghost,
  sprout: m.face_sprout,
  mushroom: m.face_mushroom,
  fish: m.face_fish,
  cup: m.face_cup,
};

const colorName: Record<Color, () => string> = {
  coral: m.color_coral,
  amber: m.color_amber,
  green: m.color_green,
  teal: m.color_teal,
  blue: m.color_blue,
  violet: m.color_violet,
  pink: m.color_pink,
  brown: m.color_brown,
  gray: m.color_gray,
  cream: m.color_cream,
};

/** 挑脸和颜色：上面两排脸都画成当前的颜色，下面一排颜色。两组单选，方向键能换。 */
export function FacePicker({ look, onChange }: { look: Look; onChange: (look: Look) => void }) {
  return (
    <div className="rounded-card bg-raised p-3">
      <div role="radiogroup" aria-label={m.face_shape()} className="grid grid-cols-6 justify-items-center gap-y-1.5">
        {FACES.map((face) => (
          <Choice key={face} name="face" label={faceName[face]()} checked={look.face === face} onPick={() => onChange({ ...look, face })} className="size-12 narrow:size-11">
            <FaceSvg look={{ face, color: look.color }} className="size-8.5" />
          </Choice>
        ))}
      </div>
      <div className="my-3 h-px bg-rule" />
      <div role="radiogroup" aria-label={m.face_color()} className="grid grid-cols-10 justify-items-center gap-y-1 narrow:grid-cols-5">
        {COLOR_NAMES.map((color) => (
          <Choice key={color} name="color" label={colorName[color]()} checked={look.color === color} onPick={() => onChange({ ...look, color })} className="size-8.5 narrow:size-11">
            <span className="size-6 rounded-full shadow-[inset_0_0_0_1px_rgb(0_0_0/0.08)] narrow:size-7" style={{ background: COLORS[color].hex }} />
          </Choice>
        ))}
      </div>
    </div>
  );
}

function Choice({ name, label, checked, onPick, className, children }: { name: string; label: string; checked: boolean; onPick: () => void; className?: string; children: ReactNode }) {
  return (
    <label title={label} className={cn("relative grid cursor-pointer place-items-center rounded-full transition-colors hover:bg-hover has-focus-visible:outline-2 has-focus-visible:outline-focus", checked && "shadow-[inset_0_0_0_2px_var(--color-muted)]", className)}>
      <input type="radio" name={name} checked={checked} onChange={onPick} aria-label={label} className="sr-only" />
      {children}
    </label>
  );
}
