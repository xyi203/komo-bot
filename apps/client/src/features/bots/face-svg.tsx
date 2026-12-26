import type { ReactNode } from "react";
import type { Face } from "./face";

// 六张脸：实心圆角外形加两只偏着看的眼睛，48×48。颜色写死，深浅底上都看得清。

const SHAPES: Record<Face, ReactNode> = {
  bubble: <><path d="M24 5C36 5 44 12.500 44 22.500S36 40 24 40c-2 0-4-.2-5.800-.6C15.500 42.500 11.500 44 8 44c1.800-2.200 2.700-5 2.500-7.700C6.300 33 4 28.200 4 22.500C4 12.500 12 5 24 5z" fill="#ff7a5c" stroke="#ff7a5c" strokeWidth="2" strokeLinejoin="round" strokeLinecap="round"/><g transform="rotate(-14 27.5 21)"><rect x="20.6" y="15.75" width="4.8" height="10.5" rx="2.4" fill="#fff"/><rect x="29.6" y="14.55" width="4.8" height="10.5" rx="2.4" fill="#fff"/></g></>,
  bug: <><path d="M24 14C35 14 42 21 42 30S35 45 24 45S6 39 6 30S13 14 24 14z" fill="#4d9bff"/><path d="M16 17C15 11 12.500 7.500 8.500 6M32 17C33 11 35.500 7.500 39.500 6" fill="none" stroke="#4d9bff" strokeWidth="5" strokeLinecap="round"/><g transform="rotate(-14 27.5 28.5)"><rect x="20.6" y="23.25" width="4.8" height="10.5" rx="2.4" fill="#fff"/><rect x="29.6" y="22.05" width="4.8" height="10.5" rx="2.4" fill="#fff"/></g></>,
  star: <><path d="M24 6C26.500 15.500 32.500 21.500 42 24C32.500 26.500 26.500 32.500 24 42C21.500 32.500 15.500 26.500 6 24C15.500 21.500 21.500 15.500 24 6z" fill="#a57bff" stroke="#a57bff" strokeWidth="9" strokeLinejoin="round" strokeLinecap="round"/><g transform="rotate(-14 24.5 24.5)"><rect x="18.3" y="20" width="4.4" height="9" rx="2.2" fill="#fff"/><rect x="26.3" y="18.8" width="4.4" height="9" rx="2.2" fill="#fff"/></g></>,
  books: <><rect x="9" y="4" width="33" height="11" rx="4.500" fill="#e0a13a"/><rect x="4" y="17" width="36" height="14.500" rx="4.500" fill="#e0a13a"/><rect x="8" y="33.500" width="36" height="11" rx="4.500" fill="#e0a13a"/><g transform="rotate(-14 22 24.6)"><rect x="15.2" y="20.35" width="4.6" height="8.5" rx="2.3" fill="#fff"/><rect x="24.2" y="19.15" width="4.6" height="8.5" rx="2.3" fill="#fff"/></g></>,
  boat: <><path d="M26 5C35 9 41 17 42 26H26z" fill="#2fbf7f" stroke="#2fbf7f" strokeWidth="3" strokeLinejoin="round" strokeLinecap="round"/><path d="M20 12C14 15 9 20 7.500 26H20z" fill="#2fbf7f" stroke="#2fbf7f" strokeWidth="3" strokeLinejoin="round" strokeLinecap="round"/><path d="M5 32H43C41 39 36 43.500 30 43.500H18C12 43.500 7 39 5 32z" fill="#2fbf7f" stroke="#2fbf7f" strokeWidth="3" strokeLinejoin="round" strokeLinecap="round"/><g transform="rotate(-14 24.25 37.6)"><rect x="17.9" y="33.9" width="4.2" height="7.4" rx="2.1" fill="#fff"/><rect x="26.4" y="32.7" width="4.2" height="7.4" rx="2.1" fill="#fff"/></g></>,
  egg: <><path d="M24 3C33 3 40 14 41 24L35.500 28L29.800 23.500L24 28L18.200 23.500L12.500 28L7 24C8 14 15 3 24 3z" fill="#f3ecdd" stroke="#f3ecdd" strokeWidth="1.5" strokeLinejoin="round" strokeLinecap="round"/><path d="M7 30L12.500 34L18.200 29.500L24 34L29.800 29.500L35.500 34L41 30C40.500 39.500 33.500 45 24 45S7.500 39.500 7 30z" fill="#f3ecdd" stroke="#f3ecdd" strokeWidth="1.5" strokeLinejoin="round" strokeLinecap="round"/><g transform="rotate(-14 27.5 16)"><rect x="20.6" y="11.25" width="4.8" height="9.5" rx="2.4" fill="#19191b"/><rect x="29.6" y="10.05" width="4.8" height="9.5" rx="2.4" fill="#19191b"/></g></>,
};

export function FaceSvg({ face, className }: { face: Face; className?: string }) {
  return (
    <svg viewBox="0 0 48 48" aria-hidden="true" className={className}>
      {SHAPES[face]}
    </svg>
  );
}
