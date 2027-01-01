import { useLayoutEffect, useRef, useState } from "react";
import Icon, { type IconName } from "./Icon";
import { clampToViewport } from "../lib/viewport";
import { useDismiss } from "../hooks/useDismiss";
import { useMenuKeyboard } from "../hooks/useMenuKeyboard";

export type MenuEntry =
  | {
      icon?: IconName;
      label: string;
      shortcut?: string;
      onClick: () => void;
    }
  | { separator: true };

interface Props {
  x: number;
  y: number;
  items: MenuEntry[];
  onClose: () => void;
}

/** Floating context menu, clamped inside the viewport — design `.ctx-menu`. */
export default function ContextMenu({ x, y, items, onClose }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    // The menu is anchored at the mouse cursor, so it can open anywhere. The
    // shared clamp pulls it back from the right/bottom edges and floors it at
    // the 8px margin, so a menu taller/wider than the window stays reachable.
    setPos(clampToViewport({ x, y, width: r.width, height: r.height, margin: 8 }));
  }, [x, y]);

  useDismiss(ref, onClose);

  // Focus management on open/close plus Arrow/Home/End/Enter navigation,
  // shared with the other role="menu" popovers.
  const onKeyDown = useMenuKeyboard(ref);

  return (
    <div
      className="ctx-menu"
      ref={ref}
      role="menu"
      style={{ left: pos.left, top: pos.top }}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={onKeyDown}
    >
      {items.map((it, i) =>
        "separator" in it ? (
          <div key={i} className="ctx-sep" role="separator" />
        ) : (
          <div
            key={i}
            className="ctx-item"
            role="menuitem"
            tabIndex={-1}
            onClick={() => {
              it.onClick();
              onClose();
            }}
          >
            <span className="ctx-ico">
              {it.icon && <Icon name={it.icon} size={13} />}
            </span>
            {it.label}
            {it.shortcut && <span className="ctx-shortcut">{it.shortcut}</span>}
          </div>
        ),
      )}
    </div>
  );
}
